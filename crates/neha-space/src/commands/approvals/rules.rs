//! Adds and removes the lasting rules an approval answer can create.

use neha_space_api::responses::{Rule, RuleAddResult, RuleRemoveResult};

use super::*;

/// The content of a rule as a command names it.
pub(crate) struct RuleInput {
    pub(crate) computer: Option<Id>,
    pub(crate) tool: String,
    pub(crate) command_prefix: Option<String>,
    pub(crate) path_prefix: Option<String>,
    pub(crate) skill: Option<String>,
    pub(crate) script: Option<String>,
    pub(crate) server: Option<String>,
}

/// A rule's content as the Space records it: trimmed, normalized to the
/// Computer's path style, and checked against the tool it names.
struct NormalizedRule {
    tool: String,
    command_prefix: Option<String>,
    path_prefix: Option<String>,
    skill: Option<String>,
    script: Option<String>,
    server: Option<String>,
    /// A rule about a skill's script names both the skill and the script.
    script_rule: bool,
}

/// What the projection says about the rule a command asks for.
struct ResolvedRule {
    /// The very same rule, when the caller already made it.
    existing: Option<neha_record::state::RuleView>,
    skill: Option<Id>,
    script: Option<String>,
    server: Option<Id>,
    skill_name: Option<String>,
    server_name: Option<String>,
}

/// Resolve an implicit Home only once. After discovery the same concrete
/// target must still be the Bot's Home or one of its granted Computers.
fn rule_target(state: &State, bot: Id, account: Id, requested: Option<Id>) -> Result<Id, ApiError> {
    let home = state
        .owned_bot(bot, account)
        .ok_or_else(|| ApiError::not_found("no such Bot"))?
        .computer;
    let target = requested.unwrap_or(home);
    if target != home {
        let computer = state
            .computers
            .get(&target)
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if computer.owner != account || !state.has_computer_grant(target, bot) {
            return Err(ApiError::invalid_argument(
                "the Bot may not act on that Computer",
            ));
        }
    }
    Ok(target)
}

/// Adds a lasting rule about a Bot the caller owns.
pub(crate) async fn rule_add(
    envelope: CommandEnvelope<'_, &ApprovalsEnv<'_>>,
    bot: Id,
    effect: RuleEffect,
    input: RuleInput,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = envelope;
    // A command that already ran replays its recorded answer before any
    // discovery: the rule it recorded needs no server today.
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // A rule covers one Computer. Absent names the Bot's Home Computer, and a
    // granted Computer is accepted only while the grant holds.
    let target = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        rule_target(&state, bot, account.id, input.computer)?
    };
    let path_style = context.computers.links.path_style(target);
    let rule = normalize_rule(input, path_style, effect)?;
    // A rule that names no server and no script matches a tool name, whether
    // the Bot loop runs it or every MCP server of that name's tool. A name
    // the loop does not run may still be one a server offers, so it is
    // discovered rather than refused: only a name one of the servers this
    // Bot may call actually lists is accepted, and an unreachable server
    // lists nothing. Discovery is bounded per server and runs before this
    // command takes the approvals lock, so no lock is held across the
    // network. A built-in name needs no discovery: the loop always offers it.
    if rule.server.is_none() && !rule.script_rule && !neha_loop::tools::is_builtin(&rule.tool) {
        discover_unnamed_tool(context, bot, account.id, &rule).await?;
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
    let mut validated_server = None;
    if rule.server.is_some() && !rule.script_rule && !neha_loop::tools::is_builtin(&rule.tool) {
        validated_server = Some(discover_server_tool(context, bot, account.id, &rule).await?);
    }

    // Answers and rule changes serialize together: two clients cannot add one
    // rule twice. The network step above ran before this lock was taken, and a
    // delivery that finished while it ran replays its recorded answer here.
    let _decisions = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }

    // A grant removal can run without the approvals lock. Serialize the final
    // target check and append with assignment changes, not with discovery.
    let _assignment = context.core.locks.computer_assignments().await;
    let resolved = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        resolve_rule(
            &state,
            bot,
            account.id,
            &rule,
            effect,
            validated_server,
            target,
        )?
    };
    // A User's Ask rule tightens a Hosted Computer's sandbox actions too, so
    // a Computer-action rule is recorded for either Computer kind. A rule may
    // never be the whole answer to a boundary Space management action: those
    // always ask once, so no Allow rule may name one.
    if effect == RuleEffect::Allow
        && resolved.server.is_none()
        && neha_loop::tools::space_management_tool_never_covered(&rule.tool)
    {
        return Err(ApiError::invalid_argument(
            "an Allow rule never covers this Space management action",
        ));
    }
    if let Some(existing) = resolved.existing {
        // The same rule made twice is the rule that already exists. Record the
        // answer, so deleting the rule later cannot turn a retry into a new
        // rule with a new identifier.
        // The record keeps identities; a reader that shows the rule after
        // adding it gets the names the listing shows too.
        let answer = replayed_rule(existing, resolved.skill_name, resolved.server_name);
        let result = serde_json::to_value(&answer).map_err(json_error)?;
        context
            .core
            .store
            .record_command_result(
                command_id,
                &fingerprint,
                envelope.account.id,
                result.clone(),
            )
            .await
            .map_err(store_error)?;
        if let Some(outcome) =
            replay_owned(context.core.store, command_id, &fingerprint, account).await?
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

    let added = Id::new();
    let (draft, answer) = rule_draft(added, bot, account.id, effect, &resolved, &rule, target);
    let result = serde_json::to_value(&answer).map_err(json_error)?;
    let appended = append(
        context.core.store,
        envelope.account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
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

/// Checks a rule's content from its fields alone and normalizes it to the
/// Computer's path style.
fn normalize_rule(
    input: RuleInput,
    path_style: neha::folder::PathStyle,
    effect: RuleEffect,
) -> Result<NormalizedRule, ApiError> {
    let RuleInput {
        computer: _,
        tool,
        command_prefix,
        path_prefix,
        skill,
        script,
        server,
    } = input;
    let tool = tool.trim().to_owned();
    if tool.is_empty() {
        return Err(ApiError::invalid_argument("a rule needs a tool"));
    }
    let plain_rule = server.is_none() && skill.is_none() && script.is_none();
    // A managed start is a shell command under the same fence, so the lasting
    // rule a User writes for it is the `shell` rule the approval path reads.
    // Stored under the tool's own name it could never match, and the command
    // would run without the ask the User wrote.
    let tool = if plain_rule {
        neha_loop::tools::approval_tool(&tool).to_owned()
    } else {
        tool
    };
    // Reading, writing, stopping, or listing a session the Run already started
    // asks no approval and reads no rule: the Computer refuses any request
    // that does not name this Run's own session. A lasting rule for one of
    // them could therefore never match, so it is refused instead of recorded.
    if plain_rule
        && matches!(
            tool.as_str(),
            neha_loop::tools::PROCESS_READ
                | neha_loop::tools::PROCESS_WRITE
                | neha_loop::tools::PROCESS_STOP
                | neha_loop::tools::PROCESS_LIST
        )
    {
        return Err(ApiError::invalid_argument(format!(
            "no lasting rule can cover the {tool} tool: a managed start is judged by a shell rule, a cross-boundary process_write asks a card that names no rule, and the other session calls ask no approval at all"
        )));
    }
    // A lasting rule covers a Computer action; a record tool is an operation
    // the rules never see. A Vault tool is one too: its call never asks the
    // approvals, so a rule about it could never match. A management tool is a
    // Run operation, but an Ask rule tightens one of its default-allow writes
    // and an Allow rule never covers a boundary action, so a management rule
    // is kept. A server's tool may share a built-in name, and a server rule
    // names its server, so only a rule with no server can mistake one for a
    // Computer action.
    if server.is_none()
        && skill.is_none()
        && script.is_none()
        && (neha_loop::tools::is_memory(&tool)
            || neha_loop::tools::is_plan(&tool)
            || neha_loop::tools::is_credential(&tool)
            || neha_loop::tools::is_present_action(&tool)
            || neha_loop::tools::is_present_card(&tool)
            || neha_loop::tools::is_present_task_status(&tool)
            || neha_loop::tools::is_present_widget(&tool)
            || neha_loop::tools::is_bot_template(&tool)
            || neha_loop::tools::is_skill_save(&tool)
            || neha_loop::tools::is_self_container(&tool))
    {
        return Err(ApiError::invalid_argument(
            "a lasting rule names a Computer action, not a record tool",
        ));
    }
    // A Hosted screen action runs in the isolated sandbox, so an Allow rule for
    // one would never match: only a historical first-screen answer writes the
    // rules that cover a screen. An Ask rule is the User's deliberate
    // tightening and is accepted, so the sandbox can be made to ask again.
    if server.is_none()
        && skill.is_none()
        && script.is_none()
        && neha_loop::tools::is_screen(&tool)
        && effect == RuleEffect::Allow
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
            Some(neha::folder::lexical_for(prefix, path_style))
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
                | neha_loop::tools::EDIT_FILE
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

    Ok(NormalizedRule {
        tool,
        command_prefix,
        path_prefix,
        skill,
        script,
        server,
        script_rule,
    })
}

/// Refuses a tool name that none of the Bot's servers lists.
///
/// Only a rule that names no server reaches this: a built-in name is offered
/// by the loop itself, and a server rule is checked against that one server
/// by [`discover_server_tool`]. A Bot may reach a Space server's tool or its
/// owner's connected Computer MCP server's tool, so both are discovered; a
/// Bot with neither lists nothing, and a non-built-in name is refused.
/// Another User's Bot is answered as missing by the write below, and a rule
/// that cannot be recorded is worth no discovery.
async fn discover_unnamed_tool(
    context: &ApprovalsEnv<'_>,
    bot: Id,
    account: Id,
    rule: &NormalizedRule,
) -> Result<(), ApiError> {
    let owned = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.owned_bot(bot, account).is_some()
    };
    if !owned {
        return Ok(());
    }
    let solo_local = context.core.state.read().is_ok_and(|state| {
        crate::commands::authority::is_solo_local(context.core.deployment, &state)
    });
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let offered = offered_tools(
        context.core.state,
        context.core.store.backend(),
        context.core.config.policy.security.clone(),
        context.secrets.oauth,
        &deployment.oauth_clients,
        Some(context.plugins.mcp_tools),
        context.secrets.provider_keys,
        bot,
        account,
        false,
        solo_local,
        neha_bot::run::ScreenOffer::NONE,
        None,
        None,
        Some(context.computers.links),
        None,
        // A rule names a tool, so this discovery never sends the index to a
        // Model and needs no window.
        0,
        false,
    )
    .await;
    let known = offered
        .mcp
        .by_name
        .values()
        .any(|exposed| exposed.tool == rule.tool);
    if !known {
        return Err(ApiError::invalid_argument(format!(
            "there is no tool named {}",
            rule.tool
        )));
    }
    Ok(())
}

/// Finds the server a named rule's tool lives on, and returns its identifier.
///
/// The identifier is the one the write records: discovery runs before the
/// approvals lock, so the name can reach a different server before the rule
/// is recorded, and the write re-checks the resolved id. A named rule that
/// needs discovery is answered here: it cannot be recorded from a name the
/// Bot cannot call, and it cannot fall through to the write and skip the
/// tool check.
async fn discover_server_tool(
    context: &ApprovalsEnv<'_>,
    bot: Id,
    account: Id,
    rule: &NormalizedRule,
) -> Result<Id, ApiError> {
    let name = rule
        .server
        .as_deref()
        .expect("a server rule names its server");
    let (owned, target, usable) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let target = state.mcp_named(name.trim()).map(|view| view.server);
        let usable = target.is_some_and(|server| {
            state
                .mcps_of(bot, account)
                .iter()
                .any(|known| known.server == server)
        });
        (state.owned_bot(bot, account).is_some(), target, usable)
    };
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
    let solo_local = context.core.state.read().is_ok_and(|state| {
        crate::commands::authority::is_solo_local(context.core.deployment, &state)
    });
    let deployment = context.plugins.snapshot(context.core.config).await?;
    let offered = offered_tools(
        context.core.state,
        context.core.store.backend(),
        context.core.config.policy.security.clone(),
        context.secrets.oauth,
        &deployment.oauth_clients,
        Some(context.plugins.mcp_tools),
        context.secrets.provider_keys,
        bot,
        account,
        false,
        solo_local,
        neha_bot::run::ScreenOffer::NONE,
        None,
        None,
        Some(context.computers.links),
        None,
        // A rule names a tool, so this discovery never sends the index to a
        // Model and needs no window.
        0,
        false,
    )
    .await;
    let known = offered
        .mcp
        .by_name
        .values()
        .any(|exposed| exposed.server == target && exposed.tool == rule.tool);
    if !known {
        return Err(ApiError::invalid_argument(format!(
            "there is no tool named {} on that server",
            rule.tool
        )));
    }
    Ok(target)
}

/// Reads what the projection holds about the rule: the skill or server it
/// names, whether the caller owns the Bot and where the Bot works, and the
/// same rule when the caller already made it.
#[allow(clippy::too_many_arguments)]
fn resolve_rule(
    state: &State,
    bot: Id,
    account: Id,
    rule: &NormalizedRule,
    effect: RuleEffect,
    validated_server: Option<Id>,
    target: Id,
) -> Result<ResolvedRule, ApiError> {
    rule_target(state, bot, account, Some(target))?;
    // A script rule names the installed skill by its identifier, so a
    // replacement under the same name never inherits the rule.
    let (skill, script, skill_name) = if rule.script_rule {
        if rule.command_prefix.is_some() || rule.path_prefix.is_some() {
            return Err(ApiError::invalid_argument(
                "a run_skill_script rule takes no command or path prefix",
            ));
        }
        let (Some(name), Some(script)) = (rule.skill.clone(), rule.script.clone()) else {
            return Err(ApiError::invalid_argument(
                "a run_skill_script rule names its skill and its script",
            ));
        };
        // Only the Bot's owner may look at what its skills hold; and only
        // a skill the Bot may use can match its call, so the lookup is the
        // same one the run makes and two libraries cannot be confused.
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
    let (server, server_name) = match &rule.server {
        Some(name) => {
            if state.owned_bot(bot, account).is_none() {
                return Err(ApiError::not_found("no such Bot"));
            }
            if let Some(validated) = validated_server {
                let usable = state
                    .mcps_of(bot, account)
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
                if !rule.script_rule && !neha_loop::tools::is_builtin(&rule.tool) {
                    return Err(ApiError::invalid_argument(
                        "the MCP server changed while the rule was being checked",
                    ));
                }
                let Some(view) = state.mcp_named(name.trim()) else {
                    return Err(ApiError::not_found("no such MCP server"));
                };
                let usable = state
                    .mcps_of(bot, account)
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
        .find(|known| {
            known.user == account
                && known.bot == bot
                && known.effect == effect
                && known.tool == rule.tool
                // A rule states the Computer it covers. A record written
                // before that dimension existed covers the Home Computer only
                // and is not the same rule as one bound to a Computer now, so
                // a User adding an SSH-bound rule is never answered with an
                // older unbound rule that no longer matches it.
                && known.computer == Some(target)
                && known.command_prefix == rule.command_prefix
                && known.path_prefix == rule.path_prefix
                && known.skill == skill
                && known.script == script
                && known.server == server
        })
        .cloned();
    Ok(ResolvedRule {
        existing,
        skill,
        script,
        server,
        skill_name,
        server_name,
    })
}

/// The rule's event and the command's answer for a rule being added.
fn rule_draft(
    rule: Id,
    bot: Id,
    account: Id,
    effect: RuleEffect,
    resolved: &ResolvedRule,
    input: &NormalizedRule,
    computer: Id,
) -> (EventDraft, RuleAddResult) {
    let draft = EventDraft::new(
        EventKind::RuleAdded,
        Author::User(account),
        json!({
            "rule": rule,
            "bot": bot,
            "computer": computer,
            "user": account,
            "effect": effect,
            "tool": input.tool,
            "command_prefix": input.command_prefix,
            "path_prefix": input.path_prefix,
            "skill": resolved.skill,
            "script": resolved.script,
            "server": resolved.server,
        }),
    )
    .acting(account);
    let answer = RuleAddResult {
        rule,
        bot,
        user: account,
        effect,
        tool: Some(input.tool.clone()),
        command_prefix: input.command_prefix.clone(),
        path_prefix: input.path_prefix.clone(),
        skill: resolved.skill,
        skill_name: resolved.skill_name.clone(),
        script: resolved.script.clone(),
        server: resolved.server,
        server_name: resolved.server_name.clone(),
        screen: None,
        app_computer: None,
        computer: Some(computer),
        seq: None,
    };
    (draft, answer)
}

/// The answer a repeated `rule_add` replays: the recorded rule with the Skill
/// and MCP server names the listing shows.
///
/// A fresh answer states every optional field explicitly; a replay keeps the
/// recorded rule's shape, where an absent Skill or server name is omitted and
/// the replay-only marker and cursor stay as recorded.
fn replayed_rule(rule: RuleView, skill_name: Option<String>, server_name: Option<String>) -> Rule {
    Rule {
        rule,
        skill_name,
        server_name,
    }
}

/// Removes a lasting rule its maker or the Bot's owner no longer wants.
pub(crate) async fn rule_remove(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    rule: Id,
) -> Result<Outcome, ApiError> {
    let _decisions = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let view = {
        let state = context
            .core
            .state
            .read()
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
    let answer = RuleRemoveResult {
        rule,
        user: account.id,
    };
    let result = serde_json::to_value(&answer).map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Answers `rule_list`: the caller's own Rules and those of the Bots the
/// caller owns, each with the Skill and MCP server names a reader can check.
pub(crate) fn rule_list_command(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    bot: Option<Id>,
) -> Result<Outcome, ApiError> {
    crate::commands::read_json(context.core.state, |state| {
        let rules: Vec<&RuleView> = state
            .rules
            .iter()
            .filter(|rule| {
                rule.user == account.id || state.owned_bot(rule.bot, account.id).is_some()
            })
            .filter(|rule| bot.is_none_or(|bot| rule.bot == bot))
            .collect();
        let mut shown = Vec::with_capacity(rules.len());
        for rule in rules {
            // A script rule names its skill by identifier in the record;
            // a reader shows the name it can check against the library.
            let skill_name = rule
                .skill
                .and_then(|skill| state.skill(skill).map(|view| view.name.clone()));
            let server_name = rule.server.and_then(|server| {
                state.mcp(server).map(|view| view.name.clone()).or_else(|| {
                    // A Computer MCP server has no Space record; its
                    // synthetic id is shown by the name the Computer still
                    // reports, exactly as the model sees it.
                    let computer = rule.computer?;
                    context
                        .computers
                        .links
                        .mcp_servers(computer)
                        .into_iter()
                        .find(|known| {
                            neha::computer::computer_mcp_server_id(computer, &known.name) == server
                        })
                        .map(|known| format!("computer:{}", known.name))
                })
            });
            shown.push(Rule {
                rule: rule.clone(),
                skill_name,
                server_name,
            });
        }
        Ok(shown)
    })
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::RuleEffect;

    use super::{NormalizedRule, RuleInput, normalize_rule, replayed_rule, resolve_rule};
    use neha_record::state::State;

    /// The rule a command asks to add, as normalization would hand it over.
    fn requested() -> NormalizedRule {
        NormalizedRule {
            tool: "shell".to_owned(),
            command_prefix: Some("git".to_owned()),
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            script_rule: false,
        }
    }

    #[test]
    fn a_bound_rule_is_not_the_unbound_rule_that_covers_the_same_home() {
        let view = crate::commands::fixtures::bot_view();
        let (account, bot, home) = (view.owner, view.id, view.computer);
        let mut state = State::default();
        state.bots.insert(bot, view);
        // A record written before rules named their Computer holds no
        // Computer. It covers a Local Home only, so it is not the rule a User
        // asks for today, and the dedupe must not answer with it.
        let mut legacy = crate::commands::fixtures::ask("shell", Some("git"), None);
        legacy.effect = RuleEffect::Allow;
        legacy.bot = bot;
        legacy.user = account;
        assert_eq!(legacy.computer, None);
        state.rules.push(legacy);

        let resolved = resolve_rule(
            &state,
            bot,
            account,
            &requested(),
            RuleEffect::Allow,
            None,
            home,
        )
        .expect("the rule resolves");
        assert!(
            resolved.existing.is_none(),
            "an unbound rule is not the same rule as one bound to this Home"
        );

        // The bound rule answers a retry once it is the one the record holds.
        let bound = Id::new();
        let mut rule = crate::commands::fixtures::ask("shell", Some("git"), None);
        rule.rule = bound;
        rule.effect = RuleEffect::Allow;
        rule.bot = bot;
        rule.user = account;
        rule.computer = Some(home);
        state.rules.push(rule);
        let resolved = resolve_rule(
            &state,
            bot,
            account,
            &requested(),
            RuleEffect::Allow,
            None,
            home,
        )
        .expect("the rule resolves");
        assert_eq!(resolved.existing.map(|rule| rule.rule), Some(bound));

        // Even an identical existing rule cannot make a stale target valid
        // when a move lands between initial lookup and the serialized write.
        state.bots.get_mut(&bot).unwrap().computer = Id::new();
        assert!(
            resolve_rule(
                &state,
                bot,
                account,
                &requested(),
                RuleEffect::Allow,
                None,
                home
            )
            .is_err()
        );
    }

    #[test]
    fn a_lasting_rule_never_names_the_skill_save_tool() {
        let input = |tool: &str| RuleInput {
            computer: None,
            tool: tool.to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
        };
        for tool in [
            neha_loop::tools::SKILL_SAVE,
            neha_loop::tools::BOT_TEMPLATE_STAGE,
            neha_loop::tools::PRESENT_CARD,
        ] {
            let error =
                normalize_rule(input(tool), neha::folder::PathStyle::Posix, RuleEffect::Ask)
                    .err()
                    .expect("a record tool cannot carry a lasting rule");
            assert!(error.to_string().contains("not a record tool"), "{error}");
        }
        assert!(
            normalize_rule(
                input("shell"),
                neha::folder::PathStyle::Posix,
                RuleEffect::Ask,
            )
            .is_ok()
        );
    }

    #[test]
    fn a_replayed_rule_add_keeps_the_computer_and_replay_only_fields() {
        let (target, app) = (Id::new(), Id::new());
        let mut rule = crate::commands::fixtures::ask("screen_act", None, None);
        rule.effect = RuleEffect::Allow;
        rule.screen = true;
        rule.app_computer = Some(app);
        rule.computer = Some(target);
        let answer = replayed_rule(
            rule.clone(),
            Some("notes".to_owned()),
            Some("github".to_owned()),
        );
        let wire = serde_json::to_value(&answer).unwrap();
        assert_eq!(wire["computer"], serde_json::json!(target));
        assert_eq!(wire["screen"], serde_json::json!(true));
        assert_eq!(wire["app_computer"], serde_json::json!(app));
        assert_eq!(wire["seq"], serde_json::json!(rule.seq));
        assert_eq!(wire["skill_name"], serde_json::json!("notes"));
        assert_eq!(wire["server_name"], serde_json::json!("github"));

        // A rule recorded before rules named their Computer keeps the field
        // absent while the replay-only marker stays as recorded.
        let mut legacy = crate::commands::fixtures::ask("shell", Some("git"), None);
        legacy.computer = None;
        let answer = replayed_rule(legacy, None, None);
        let wire = serde_json::to_value(&answer).unwrap();
        assert!(wire.get("computer").is_none());
        assert!(wire.get("skill_name").is_none());
        assert!(wire.get("server_name").is_none());
        assert_eq!(wire["screen"], serde_json::json!(false));
    }
}
