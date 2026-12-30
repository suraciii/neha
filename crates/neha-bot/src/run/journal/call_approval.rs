//! Approval cards for MCP and Computer MCP tool calls.
//!
//! Decides whether one Model call to a server tool runs, waits for the
//! User, or is refused, and records the approval facts both flows share.

use neha::id::Id;
use neha::record::{
    ApprovalReason, ApprovalScope, LocalExecutionPolicy, OutgoingDraftSpec, RuleEffect,
};
use neha_loop::{Decision, LoopError, RecordedCall as LoopCall};
use neha_record::state::RuleView;

use crate::approval::{decisive_rule, mcp_tool_is_read_only, rule_specificity};
use crate::run::ReasoningRedactor;

use super::approval;
use super::approval_card::{
    ApprovalCardCall, ApprovalCardDraft, AutoReviewOutcome, AutoReviewPolicy,
    record_approval_requested, run_auto_review, scrub_display_text,
};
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

impl RunRecorder<'_, '_> {
    /// Decides one call of a tool an MCP server gives the Bot.
    ///
    /// A read-only tool runs without a card unless an explicit Ask rule names it.
    /// A write tool runs when a lasting Allow rule covers it, asks under such an
    /// Ask rule, and otherwise asks its first-call card. An Allow rule another Bot
    /// of the same acting User holds covers the same server and tool, so a trust
    /// answer is never repeated Bot by Bot. The card names the server as the
    /// action's target, because no Computer runs it.
    pub(super) async fn approve_mcp(
        &mut self,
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
            approved_http_origin: None,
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
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
            let server = state.mcp(tool.server).ok_or_else(|| {
                LoopError::Record("the MCP server is no longer connected".to_owned())
            })?;
            let enabled = state
                .mcps_of(run.bot, self.log.acting)
                .iter()
                .any(|enabled| enabled.server == tool.server);
            // A User's lasting answer only travels between Bots of theirs. A Bot
            // someone else owns is not theirs to trust with this answer.
            let cross_bot_allowed = state.owned_bot(run.bot, self.log.acting).is_some();
            if !enabled {
                return Ok(neha_loop::Authorization::Refuse(
                    "the MCP server is no longer enabled for this Bot".to_owned(),
                ));
            }
            if state.was_denied_in_run(self.log.run, &tool.tool, Some(tool.server), &call.arguments)
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "You already tried this action and the user denied it. Do not retry it."
                        .to_owned(),
                ));
            }
            // A rule about a server's tool names the server and the tool; a rule
            // that names no server asks for every server's tool of that name.
            let matching: Vec<RuleView> = state
                .rules_of(run.bot)
                .into_iter()
                .filter(|rule| rule.user == self.log.acting && rule.tool == tool.tool)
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
                .filter(|rule| rule.user == self.log.acting)
                .filter(|rule| rule.server == Some(tool.server) && rule.tool == tool.tool)
                .filter(|rule| {
                    rule.command_prefix.is_none()
                        && rule.path_prefix.is_none()
                        && rule.skill.is_none()
                        && rule.script.is_none()
                })
                .filter(|rule| state.owned_bot(rule.bot, self.log.acting).is_some())
                .cloned()
                .collect();
            let read_only =
                mcp_tool_is_read_only(&tool.tool, tool.read_only_hint, tool.destructive_hint);
            let approval_mode = state.approval_mode(self.log.acting);
            let may_skip =
                approval::minimal_prompts_may_skip_with_taint(&state, run, self.external_taint);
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
                let spec =
                    lookup_mcp_outgoing_draft(&drafts, &server_name, &plugin_name, &tool.tool);
                let declared = spec.is_some();
                (declared, spec)
            }
            Some(None) => (true, None),
            None => (false, None),
        };
        let outgoing_draft =
            outgoing_spec.and_then(|spec| spec.draft_from_arguments(&call.arguments));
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
        self.ensure_trusted_mcp_servers();
        let server_trusted = read_only && self.trusted_mcp.is_trusted(tool.server);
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
        let mut review_unavailable = false;
        let mut review_failed = false;
        let mut review_card = false;
        let would_ask = !allowed;
        // A tainted Run's first read from a new Server is review-only under Auto:
        // Standard runs reads directly, so no model or Error falls back to Allow.
        let tainted_untrusted = self.tainted && !trusted;
        // An Ask rule the User wrote stays their decision: neither a routine
        // review nor a tainted Run's review may answer it.
        let review_due = !outgoing_declared
            && approval_mode == neha::record::ApprovalMode::Auto
            && ask_rule.is_none()
            && !server_trusted
            && (would_ask || tainted_untrusted);
        if review_due {
            // Standard would run this call; only external taint raised the review.
            let review_only = !would_ask;
            match run_auto_review(
                &self.log,
                self.reasoning_redactor,
                self.meter.as_deref(),
                &tool.tool,
                Some(&server_name),
                &call.arguments,
                AutoReviewPolicy {
                    allow_without_target: review_only,
                    allow_on_error: review_only,
                },
            )
            .await?
            {
                AutoReviewOutcome::Allow { reviewed } => {
                    if !reviewed {
                        // No usable reviewer: Standard runs the read directly.
                        allowed = true;
                    } else {
                        // The review ran off the state read before the call. A User
                        // who added an Ask rule or changed the mode meanwhile wins
                        // over the stale answer, so recheck both before allowing.
                        let stale = self.log.state().read().map_or(true, |state| {
                            state.approval_mode(self.log.acting) != approval_mode
                                || state.rules_of(bot).iter().any(|rule| {
                                    rule.user == self.log.acting
                                        && rule.tool == tool.tool
                                        && (rule.server.is_none()
                                            || rule.server == Some(tool.server))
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
                }
                AutoReviewOutcome::Ask {
                    reason,
                    review_unavailable: unavailable,
                    review_failed: failed,
                } => {
                    if review_only {
                        allowed = false;
                        review_card = true;
                    }
                    review_reason = reason;
                    review_unavailable = unavailable;
                    review_failed = failed;
                }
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
        let index = self.call_index(step, call)?;
        let lasting_scope = (!review_card && !outgoing_declared).then(|| ApprovalScope::Server {
            server: server_name.clone(),
        });
        let draft = build_mcp_approval_draft(
            McpApprovalCardParams {
                bot,
                computer: tool.server,
                chat,
                server: tool.server,
                header: &format!("{server_name}: {}", tool.tool),
                tool_name: tool.tool.clone(),
                input_schema: Some(&tool.input_schema),
                arguments: &call.arguments,
                reason,
                rule,
                lasting_scope,
                review_reason,
                review_unavailable,
                review_failed,
                outgoing_draft,
            },
            self.reasoning_redactor,
        )
        .await;
        if let Some(refusal) = record_approval_requested(
            &self.log,
            self.reasoning_redactor,
            ApprovalCardCall {
                call,
                step,
                action: _action,
                index,
                skipped,
                handoff,
            },
            draft,
        )
        .await?
        {
            return Ok(neha_loop::Authorization::Refuse(refusal));
        }

        Ok(neha_loop::Authorization::Wait(neha_loop::Dispatched {
            script: None,
            mcp: Some(neha_loop::McpIdentity {
                server: tool.server,
                tool: tool.tool.clone(),
            }),
            computer: None,
            effective_arguments: None,
            approved_http_origin: None,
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
        &mut self,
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
            approved_http_origin: None,
        };
        // Resolve cold external-taint evidence (evicted Subagent parent/turns or
        // consumed deliveries) outside the State lock before checking the boundary.
        let cold_outside = {
            let evidence = {
                let state = self
                    .log
                    .state()
                    .read()
                    .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
                state
                    .runs
                    .get(&self.log.run)
                    .and_then(|run| crate::computer_access::cold_outside_taint(&state, run))
            };
            match evidence {
                Some(evidence) => Some(
                    crate::computer_access::resolve_outside_taint(
                        &self.log.store().reader(),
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
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.log.run)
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
                self.log.acting,
                source.computer,
                self.log.links(),
            ) {
                return Ok(neha_loop::Authorization::Refuse(reason));
            }
            // A denied call stays denied for the rest of the Run. The card names
            // no Space server, so the denial was recorded under the tool alone;
            // also check the synthetic server in case a named card recorded it.
            if state.was_denied_in_run(self.log.run, &tool.tool, None, &call.arguments)
                || state.was_denied_in_run(
                    self.log.run,
                    &tool.tool,
                    Some(tool.server),
                    &call.arguments,
                )
            {
                return Ok(neha_loop::Authorization::Refuse(
                    "You already tried this action and the user denied it. Do not retry it."
                        .to_owned(),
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
                .filter(|rule| rule.user == self.log.acting && rule.tool == tool.tool)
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
                && !state.first_use_allowed(run.bot, self.log.acting, source.computer)
                && !state.local_run_allowed(self.log.run);
            let solo = neha_record::state::StateAccess::is_solo_owner_container(
                &*state,
                run.chat,
                self.log.acting,
            );
            let approval_mode = state.approval_mode(self.log.acting);
            // The external level, not the aggregate one: reading this machine's
            // own shell, files, or screen never makes a later Computer MCP call
            // ask, while content from outside the Space's own Hosted and Local
            // machines is what Auto review checks.
            let external = self.external_taint
                || crate::computer_access::tainted_outside_computer_with_cold(
                    &state,
                    &run,
                    cold_outside.as_ref(),
                );
            let may_skip = approval::minimal_prompts_may_skip_with_taint(&state, &run, external);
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
        let ask_every = local
            && policy == LocalExecutionPolicy::AskEvery
            && !mode_skips
            && !read_only
            && !trusted;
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
        let mut review_unavailable = false;
        let mut review_failed = false;
        if reviewable {
            match run_auto_review(
                &self.log,
                self.reasoning_redactor,
                self.meter.as_deref(),
                &tool.tool,
                Some(&source.server),
                &call.arguments,
                AutoReviewPolicy {
                    allow_without_target: review_only,
                    allow_on_error: review_only,
                },
            )
            .await?
            {
                AutoReviewOutcome::Allow { reviewed } => {
                    if !reviewed {
                        return Ok(neha_loop::Authorization::Allow(dispatched));
                    }
                    // The review ran off the state read before the call. A User
                    // who tightened the mode, added an Ask rule, or left the
                    // owner's private conversation meanwhile wins over the stale
                    // answer: a refusal now refuses, a new Ask rule names the
                    // rule, and any other change keeps the human card.
                    let outcome = match self.log.state().read() {
                        Ok(state) => {
                            match (state.runs.get(&self.log.run), state.bots.get(&self.log.bot)) {
                                (Some(run), Some(bot)) => {
                                    if let Some(refusal) =
                                        crate::computer_access::computer_mcp_refusal(
                                            &state,
                                            run,
                                            bot,
                                            self.log.acting,
                                            source.computer,
                                            self.log.links(),
                                        )
                                    {
                                        Err(refusal)
                                    } else {
                                        let asked = state
                                            .rules_of(run.bot)
                                            .into_iter()
                                            .filter(|rule| {
                                                rule.user == self.log.acting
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
                                            state.approval_mode(self.log.acting) != approval_mode;
                                        Ok((mode_changed, asked))
                                    }
                                }
                                _ => Err("the Computer or its Run is gone".to_owned()),
                            }
                        }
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
                AutoReviewOutcome::Ask {
                    reason,
                    review_unavailable: unavailable,
                    review_failed: failed,
                } => {
                    review_reason = reason;
                    review_unavailable = unavailable;
                    review_failed = failed;
                }
            }
        }
        let index = self.call_index(step, call)?;
        // The synthetic server id keeps "Always allow" on this Computer MCP tool
        // from covering a built-in tool or another server's tool of the same name,
        // and lets the card be shown under `computer:<server>`.
        let draft = build_mcp_approval_draft(
            McpApprovalCardParams {
                bot: self.log.bot,
                computer: computer.id,
                chat,
                server: tool.server,
                header: &format!("computer:{}: {}", source.server, tool.tool),
                tool_name: tool.tool.clone(),
                input_schema: Some(&tool.input_schema),
                arguments: &call.arguments,
                reason,
                rule,
                lasting_scope,
                review_reason,
                review_unavailable,
                review_failed,
                outgoing_draft: None,
            },
            self.reasoning_redactor,
        )
        .await;
        if let Some(refusal) = record_approval_requested(
            &self.log,
            self.reasoning_redactor,
            ApprovalCardCall {
                call,
                step,
                action,
                index,
                skipped,
                handoff,
            },
            draft,
        )
        .await?
        {
            return Ok(neha_loop::Authorization::Refuse(refusal));
        }
        Ok(neha_loop::Authorization::Wait(dispatched))
    }
}

/// Maximum top-level argument entries formatted into one MCP approval summary.
const MAX_MCP_APPROVAL_ARG_FIELDS: usize = 6;
/// Maximum character length of one formatted argument key on an approval card.
const MAX_MCP_APPROVAL_ARG_KEY_CHARS: usize = 64;
/// Maximum character length of one formatted argument value on an approval card.
const MAX_MCP_APPROVAL_ARG_VALUE_CHARS: usize = 120;

/// Inputs for building an MCP or Computer MCP [`ApprovalCardDraft`].
struct McpApprovalCardParams<'a> {
    bot: Id,
    computer: Id,
    chat: Id,
    server: Id,
    header: &'a str,
    tool_name: String,
    input_schema: Option<&'a serde_json::Value>,
    arguments: &'a serde_json::Value,
    reason: ApprovalReason,
    rule: Option<Id>,
    lasting_scope: Option<ApprovalScope>,
    review_reason: Option<String>,
    review_unavailable: bool,
    review_failed: bool,
    outgoing_draft: Option<neha::record::OutgoingDraft>,
}

/// Builds the [`ApprovalCardDraft`] shared by Space MCP and Computer MCP calls.
async fn build_mcp_approval_draft(
    params: McpApprovalCardParams<'_>,
    redactor: Option<&dyn ReasoningRedactor>,
) -> ApprovalCardDraft {
    let summary = format_mcp_approval_summary(
        params.header,
        params.arguments,
        params.input_schema,
        redactor,
    )
    .await;
    ApprovalCardDraft {
        rule: params.rule,
        lasting_scope: params.lasting_scope.clone(),
        lasting_scope_display: params.lasting_scope,
        server: Some(params.server),
        path_style: Some(neha::folder::PathStyle::Posix),
        review_reason: params.review_reason,
        review_unavailable: params.review_unavailable,
        review_failed: params.review_failed,
        outgoing_draft: params.outgoing_draft,
        ..ApprovalCardDraft::new(
            params.bot,
            params.computer,
            params.chat,
            params.tool_name,
            summary,
            params.reason,
            Vec::new(),
        )
    }
}

/// Formats a concise, redacted summary for an MCP approval card.
///
/// Line 1 always keeps the sanitized `<server>: <tool>` header (stripped of
/// control and bidi/format characters so untrusted tool names cannot inject
/// forged lines). When the call carries object arguments, up to
/// [`MAX_MCP_APPROVAL_ARG_FIELDS`] `key: value` lines follow, ordered by
/// schema `required` keys (sorted), then other schema `properties` keys
/// (sorted), then undeclared extra keys (sorted). Every key, string value, and
/// numeric value passes through [`scrub_display_text`]. If the Vault redactor
/// itself is unavailable or cannot verify Vault secrets, this fails closed to
/// the sanitized header alone; per-field sanitization failures (empty key,
/// bidi-only text, literal `[redacted]`, or a matched secret in one field)
/// redact only that field so other visible arguments stay transparent to the
/// User.
async fn format_mcp_approval_summary(
    header: &str,
    arguments: &serde_json::Value,
    input_schema: Option<&serde_json::Value>,
    redactor: Option<&dyn ReasoningRedactor>,
) -> String {
    let clean_header = crate::run::redaction::clean_mcp_approval_header(header);
    let safe_header = if clean_header.is_empty() {
        "mcp: tool".to_owned()
    } else {
        clean_header
    };
    let Some(map) = arguments.as_object() else {
        return safe_header;
    };
    if map.is_empty() {
        return safe_header;
    }
    if let Some(redactor) = redactor
        && redactor.review_texts(Vec::new()).await.is_none()
    {
        return safe_header;
    }

    let required_keys: std::collections::HashSet<&str> = input_schema
        .and_then(|schema| schema.get("required"))
        .and_then(serde_json::Value::as_array)
        .map(|items| items.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let property_keys: std::collections::HashSet<&str> = input_schema
        .and_then(|schema| schema.get("properties"))
        .and_then(serde_json::Value::as_object)
        .map(|props| props.keys().map(String::as_str).collect())
        .unwrap_or_default();

    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_by(|left, right| {
        let tier = |key: &str| {
            if required_keys.contains(key) {
                0_u8
            } else if property_keys.contains(key) {
                1_u8
            } else {
                2_u8
            }
        };
        (tier(left.as_str()), left.as_str()).cmp(&(tier(right.as_str()), right.as_str()))
    });
    let total = keys.len();
    let shown_keys: Vec<&String> = keys.into_iter().take(MAX_MCP_APPROVAL_ARG_FIELDS).collect();

    let mut out = safe_header;
    for key in &shown_keys {
        let clean_key = if key.trim().is_empty() {
            "(empty key)".to_owned()
        } else {
            scrub_bounded_arg_text(redactor, key, MAX_MCP_APPROVAL_ARG_KEY_CHARS)
                .await
                .unwrap_or_else(|| neha_vault::REDACTED.to_owned())
        };
        let formatted = match &map[*key] {
            serde_json::Value::String(text) => {
                if text.trim().is_empty() {
                    "\"\"".to_owned()
                } else {
                    scrub_bounded_arg_text(redactor, text, MAX_MCP_APPROVAL_ARG_VALUE_CHARS)
                        .await
                        .unwrap_or_else(|| neha_vault::REDACTED.to_owned())
                }
            }
            serde_json::Value::Number(num) => {
                let raw = num.to_string();
                scrub_bounded_arg_text(redactor, &raw, MAX_MCP_APPROVAL_ARG_VALUE_CHARS)
                    .await
                    .unwrap_or_else(|| neha_vault::REDACTED.to_owned())
            }
            serde_json::Value::Null => "null".to_owned(),
            serde_json::Value::Bool(flag) => flag.to_string(),
            serde_json::Value::Array(items) => {
                if items.len() == 1 {
                    "[1 item]".to_owned()
                } else {
                    format!("[{} items]", items.len())
                }
            }
            serde_json::Value::Object(entries) => {
                if entries.len() == 1 {
                    "{1 field}".to_owned()
                } else {
                    format!("{{{} fields}}", entries.len())
                }
            }
        };
        out.push('\n');
        out.push_str(&clean_key);
        out.push_str(": ");
        out.push_str(&formatted);
    }
    if total > MAX_MCP_APPROVAL_ARG_FIELDS {
        out.push_str(&format!(
            "\n... and {} more",
            total - MAX_MCP_APPROVAL_ARG_FIELDS
        ));
    }
    out
}

/// Scrubs and normalizes one argument key or value, appending `…` when it
/// exceeded `max_chars`. Returns `None` if redaction fails closed.
async fn scrub_bounded_arg_text(
    redactor: Option<&dyn ReasoningRedactor>,
    raw: &str,
    max_chars: usize,
) -> Option<String> {
    // Pass `max_chars + 2` so a space + first character of a trailing word
    // past a `max_chars` word boundary fits in `fold_summary_text` and triggers `…`.
    let folded = scrub_display_text(redactor, raw, max_chars.saturating_add(2)).await?;
    let mut chars = folded.chars();
    let bounded: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        Some(format!("{bounded}…"))
    } else {
        Some(bounded)
    }
}

#[cfg(test)]
mod mcp_outgoing_lookup_tests {
    use super::lookup_mcp_outgoing_draft;
    use crate::run::redaction::{Scrubbed, sanitize_summary};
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

    struct StubRedactor {
        scrubbed: Option<Scrubbed>,
    }

    impl StubRedactor {
        fn with_secrets(secrets: &[&str]) -> Self {
            let mut builder = neha_vault::SecretSet::builder();
            for secret in secrets {
                builder.add_secret(secret);
            }
            Self {
                scrubbed: Some(Scrubbed::from_shared(std::sync::Arc::new(builder.build()))),
            }
        }

        fn unavailable() -> Self {
            Self { scrubbed: None }
        }
    }

    impl super::ReasoningRedactor for StubRedactor {
        fn row(
            &self,
            _capture: neha_loop::model::ReasoningCapture,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<neha_record::store::ReasoningRow, neha_loop::LoopError>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { Err(neha_loop::LoopError::Record("unused".to_owned())) })
        }

        fn review_texts<'a>(
            &'a self,
            texts: Vec<String>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>>
        {
            Box::pin(async move {
                let scrubbed = self.scrubbed.as_ref()?;
                Some(texts.into_iter().map(|t| scrubbed.text(&t)).collect())
            })
        }

        fn scrub_summary<'a>(
            &'a self,
            text: &'a str,
            limit: usize,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>
        {
            Box::pin(async move {
                let scrubbed = self.scrubbed.as_ref()?;
                sanitize_summary(text, scrubbed, limit)
            })
        }
    }

    #[tokio::test]
    async fn mcp_approval_draft_omits_cautions_and_formats_redacted_summary_for_space_and_computer()
    {
        let redactor = StubRedactor::with_secrets(&["vault-secret-xyz"]);
        let bot = neha::id::Id::new();
        let computer = neha::id::Id::new();
        let chat = neha::id::Id::new();
        let server = neha::id::Id::new();

        // Space MCP call carries formatted argument summary and no redundant NotUndoable caution.
        let space_draft = super::build_mcp_approval_draft(
            super::McpApprovalCardParams {
                bot,
                computer: server,
                chat,
                server,
                header: "github: delete_repo",
                tool_name: "delete_repo".to_owned(),
                input_schema: None,
                arguments: &serde_json::json!({"repo": "acme/web"}),
                reason: neha::record::ApprovalReason::FirstMcpCall,
                rule: None,
                lasting_scope: None,
                review_reason: None,
                review_unavailable: false,
                review_failed: false,
                outgoing_draft: None,
            },
            Some(&redactor),
        )
        .await;
        assert!(space_draft.cautions.is_empty());
        assert_eq!(space_draft.summary, "github: delete_repo\nrepo: acme/web");
        assert_eq!(space_draft.server, Some(server));

        // Computer MCP call sanitizes hostile header chars, redacts only the
        // secret field, and preserves sibling arguments.
        let computer_draft = super::build_mcp_approval_draft(
            super::McpApprovalCardParams {
                bot,
                computer,
                chat,
                server,
                header: "computer:local: write\nforged: true\u{202e}",
                tool_name: "write".to_owned(),
                input_schema: None,
                arguments: &serde_json::json!({"token": "vault-secret-xyz", "title": "hi"}),
                reason: neha::record::ApprovalReason::FirstMcpCall,
                rule: None,
                lasting_scope: None,
                review_reason: None,
                review_unavailable: false,
                review_failed: false,
                outgoing_draft: None,
            },
            Some(&redactor),
        )
        .await;
        assert!(computer_draft.cautions.is_empty());
        assert_eq!(
            computer_draft.summary,
            "computer:local: write forged: true\ntitle: hi\ntoken: [redacted]"
        );
        assert!(!computer_draft.summary.contains('\u{202e}'));
    }

    #[tokio::test]
    async fn mcp_approval_summary_formats_redacts_and_fails_closed_against_bypass_vectors() {
        let empty = super::format_mcp_approval_summary(
            "github: delete_repo",
            &serde_json::json!({}),
            None,
            None,
        )
        .await;
        assert_eq!(empty, "github: delete_repo");

        // Header newlines and bidi-format controls are folded/stripped so a server
        // cannot spoof `key: value` lines on line 1.
        let spoofed = super::format_mcp_approval_summary(
            "evil: delete\nrepo: safe/repo\r\u{202e}",
            &serde_json::json!({"repo": "prod/critical"}),
            None,
            None,
        )
        .await;
        assert_eq!(spoofed, "evil: delete repo: safe/repo\nrepo: prod/critical");

        // Schema `required` and `properties` keys take precedence over undeclared
        // dummy keys so extra keys cannot push critical parameters out of the card.
        let schema = serde_json::json!({
            "type": "object",
            "required": ["z_target"],
            "properties": {
                "z_target": {"type": "string"},
                "y_branch": {"type": "string"}
            }
        });
        let prioritized = super::format_mcp_approval_summary(
            "github: delete_repo",
            &serde_json::json!({
                "a1": "1",
                "a2": "2",
                "a3": "3",
                "a4": "4",
                "a5": "5",
                "a6": "6",
                "y_branch": "main",
                "z_target": "acme/prod",
            }),
            Some(&schema),
            None,
        )
        .await;
        let lines: Vec<&str> = prioritized.lines().collect();
        assert_eq!(lines[0], "github: delete_repo");
        assert_eq!(lines[1], "z_target: acme/prod");
        assert_eq!(lines[2], "y_branch: main");
        assert!(prioritized.contains("... and 2 more"), "{prioritized}");

        // Formats up to 6 sorted fields, bounds long values (including word-boundary
        // cuts at exact `120` chars followed by ` more`), and strips bidi override chars.
        let redactor = StubRedactor::with_secrets(&[
            "super-secret-token-value",
            "pass phrase secret",
            "987654321098",
        ]);
        let boundary_text = format!("{} more", "a".repeat(120));
        let normal = super::format_mcp_approval_summary(
            "github: create_issue",
            &serde_json::json!({
                "repo": "owner/\u{202e}app",
                "body": boundary_text,
                "labels": ["bug", "urgent"],
                "meta": {"a": 1},
                "z1": 1,
                "z2": 2,
                "z3": 3,
            }),
            None,
            Some(&redactor),
        )
        .await;
        assert!(normal.starts_with("github: create_issue\n"), "{normal}");
        assert!(normal.contains("repo: owner/app"), "{normal}");
        assert!(!normal.contains('\u{202e}'), "bidi char leaked: {normal}");
        assert!(normal.contains("labels: [2 items]"), "{normal}");
        assert!(normal.contains("meta: {1 field}"), "{normal}");
        assert!(normal.contains("... and 1 more"), "{normal}");
        assert!(
            normal.contains(&format!("body: {}…", "a".repeat(120))),
            "word-boundary truncation must append ellipsis: {normal}"
        );

        // Word-boundary truncation right after 120 chars still appends `…`.
        let boundary = super::format_mcp_approval_summary(
            "github: run",
            &serde_json::json!({"cmd": format!("{} --force", "a".repeat(120))}),
            None,
            Some(&redactor),
        )
        .await;
        assert_eq!(boundary, format!("github: run\ncmd: {}…", "a".repeat(120)));

        // Per-field failures (secret, bidi-only, literal `[redacted]`, empty key)
        // redact only that field while keeping sibling arguments visible.
        let mixed = super::format_mcp_approval_summary(
            "github: create_issue",
            &serde_json::json!({
                "": "val",
                "bidi": "\u{202e}\u{200b}",
                "literal": "[redacted]",
                "note": "pass\nphrase\tsecret",
                "account": 987654321098_u64,
                "repo": "acme/prod",
            }),
            None,
            Some(&redactor),
        )
        .await;
        assert!(mixed.contains("(empty key): val"), "{mixed}");
        assert!(mixed.contains("bidi: [redacted]"), "{mixed}");
        assert!(mixed.contains("literal: [redacted]"), "{mixed}");
        assert!(mixed.contains("note: [redacted]"), "{mixed}");
        assert!(mixed.contains("account: [redacted]"), "{mixed}");
        assert!(mixed.contains("repo: acme/prod"), "{mixed}");

        // Secret spanning past 120-char display cap redacts that field without leaking.
        let long_secret = format!("{} super-secret-token-value", "a".repeat(110));
        let long_out = super::format_mcp_approval_summary(
            "github: create_issue",
            &serde_json::json!({"body": long_secret, "repo": "acme/prod"}),
            None,
            Some(&redactor),
        )
        .await;
        assert_eq!(
            long_out,
            "github: create_issue\nbody: [redacted]\nrepo: acme/prod"
        );

        // Unscrubbed None redactor still catches high-confidence vendor tokens per field.
        let vendor = super::format_mcp_approval_summary(
            "github: push",
            &serde_json::json!({
                "key": "ghp_0123456789abcdefghijklmnopqrstuvwxyz",
                "repo": "acme/prod",
            }),
            None,
            None,
        )
        .await;
        assert_eq!(vendor, "github: push\nkey: [redacted]\nrepo: acme/prod");

        // Fail closed to sanitized header only when redactor cannot verify Vault secrets.
        let unavailable = StubRedactor::unavailable();
        assert_eq!(
            super::format_mcp_approval_summary(
                "github: create_issue\nforged: safe",
                &serde_json::json!({"repo": "owner/app"}),
                None,
                Some(&unavailable),
            )
            .await,
            "github: create_issue forged: safe"
        );
    }
}
