//! Resuming and recovering a Run after a wait or an interruption.
//!
//! The record holds everything a Run needs to continue: the reply, the call
//! identifiers, and the actions that finished. Planning is a pure read of the
//! record ([`prepare_resume`] and [`prepare_recovery`]); the execution itself
//! is [`super::execution`]'s.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use neha::id::Id;
#[cfg(test)]
use neha::record::ActionStatus as RecordedActionStatus;
use neha::record::Event;
use neha_computer::Picture;
use neha_loop::Resume;

use super::execution::link_allowed_origins;
use crate::commands::plane::CommandPlane;
use crate::commands::store_error;
use crate::computer_link::ComputerLinks;
use crate::error::ApiError;
use crate::secrets::Secrets;
use neha::diagnostics::scrub_error;
#[cfg(test)]
use neha_bot::run::PendingRun;
use neha_bot::run::RunDeps;
#[cfg(test)]
use neha_bot::run::record_recovered_action as record_recovered_action_with;
use neha_bot::run::{
    ContinuePlan, Finished, McpCatalog, OfferedTools, RecoveryInput, RecoveryPlan, RunQueue,
    fail_resume, fail_run, fail_run_with_code, finish_recovered_final,
    history_messages_from_snapshot, load_history_snapshot, load_resume_continuation,
    prepare_recovery_snapshot, replay_pictures, restore_loaded_tools, resume_pending_with_billing,
    screens_offered, subagent_history_from_snapshot,
};
#[cfg(test)]
use neha_bot::run::{plan_recovery, plan_resume};
use neha_record::state::State;
use neha_record::state::waits::ResumeKind;
use neha_record_sql::store::ProjectedStore;
#[cfg(test)]
use neha_record_sql::store::read::HistoryRequest;
use neha_record_sql::store::read::HistorySnapshot;

use super::execution::{FinishInput, finish_quiet_run, finish_run_with, offered_tools_with};
#[cfg(test)]
use neha_bot::run::redaction::Scrubbed;

/// Starts the pending Computer MCP servers a resumed Run already loaded or is
/// waiting to call, before rebuilding its recorded tool schemas or planning a
/// resume.
///
/// A clear link cache after reconnect/restart leaves those servers in the
/// catalog as pending groups even though the Run already holds their recorded
/// `load_tools` answers or a pending approval. The shared Computer MCP list
/// task supplies the full startup budget; only a server this Run actually
/// references is started, and the record's runtime permissions are rechecked.
pub(crate) async fn ensure_resumed_computer_mcp_tools(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    links: &ComputerLinks,
    run: &neha_record::state::RunView,
    latest_approval: Option<&neha_record::state::ApprovalView>,
    offered: &mut OfferedTools,
) {
    let pending_groups = offered.mcp.pending_computer_groups().to_vec();
    if pending_groups.is_empty() {
        return;
    }
    let mut exact_servers: Vec<Id> = Vec::new();
    let mut referred_names: Vec<String> = Vec::new();
    let mut gateway_referred_names: Vec<String> = Vec::new();
    let mut loaded_names: Vec<String> = Vec::new();
    let mut needed_tools: Vec<(Id, String)> = Vec::new();
    let mut gateway_needed_tools: Vec<(Id, String)> = Vec::new();
    if let Ok(state_ref) = state.read() {
        for reply in state_ref.run_replies(run.id) {
            for call in &reply.calls {
                let is_gateway_call = call.model_name.as_deref()
                    == Some(neha_loop::tools::CALL_MCP_TOOL)
                    || (call.server.is_none() && neha_loop::tools::is_call_mcp_tool(&call.tool));
                if let Some(server) = call.server
                    && neha::computer::is_computer_mcp_server(server)
                {
                    push_unique(&mut exact_servers, server);
                    let identity = (server, call.tool.clone());
                    if is_gateway_call {
                        if !gateway_needed_tools.contains(&identity) {
                            gateway_needed_tools.push(identity);
                        }
                    } else if !needed_tools.contains(&identity) {
                        needed_tools.push(identity);
                    }
                }
                if is_gateway_call {
                    if let Ok(gateway) = neha_loop::tools::unwrap_call_mcp_tool(&call.arguments) {
                        push_unique(&mut gateway_referred_names, gateway.tool);
                    }
                } else if let Some(model_name) = call.model_name.as_deref() {
                    push_unique(&mut referred_names, model_name.to_owned());
                }
                if call.server.is_none() && neha_loop::tools::is_load_tools(&call.tool) {
                    if let Some(requested) = call
                        .arguments
                        .get("tools")
                        .and_then(serde_json::Value::as_array)
                    {
                        for name in requested.iter().filter_map(serde_json::Value::as_str) {
                            for group in &pending_groups {
                                let exact = name == group.server_name
                                    || name.strip_prefix(&group.server_name).is_some_and(|rest| {
                                        rest.starts_with('/') && rest.len() > 1
                                    });
                                if exact {
                                    push_unique(
                                        &mut exact_servers,
                                        neha::computer::computer_mcp_server_id(
                                            group.computer,
                                            &group.server,
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    if let Some(answer) =
                        state_ref
                            .memory_answers
                            .get(&(run.id, reply.step, call.call.clone()))
                        && let Ok(value) = serde_json::from_str::<serde_json::Value>(answer)
                        && let Some(loaded) =
                            value.get("loaded").and_then(|loaded| loaded.as_array())
                    {
                        for name in loaded.iter().filter_map(|name| name.as_str()) {
                            push_unique(&mut loaded_names, name.to_owned());
                        }
                    }
                }
            }
        }
    }
    // A resumed Run's latest approval may already carry the User's Allow
    // answer (decided = Some(true)); it is still the card whose call is about
    // to run. Only a denial cannot resume a Computer MCP call.
    if let Some(approval) = latest_approval.filter(|approval| approval.decided != Some(false)) {
        note_resumed_computer_approval(approval, &mut exact_servers, &mut needed_tools);
    }
    // A resumed record may also carry another undecided approval for this
    // Run; read the durable approvals rows as well.
    if let Ok(approvals) = store.reader().approvals_for_run(run.id).await {
        for approval in approvals
            .into_iter()
            .filter(|approval| approval.decided.is_none())
        {
            note_resumed_computer_approval(&approval, &mut exact_servers, &mut needed_tools);
        }
    }
    // An approval card whose recorded RunReply call used `call_mcp_tool` keeps
    // its server in `exact_servers` so discovery runs, without injecting a
    // direct `mcp__*` schema into top-level `offered.tools`.
    needed_tools.retain(|identity| !gateway_needed_tools.contains(identity));
    // Start the exact servers named by recorded calls, load_tools arguments,
    // and approval cards first in recorded order, so a normalized-name server
    // (`foo_bar`) cannot be preempted by an earlier-sorted sibling (`foo.bar`).
    for server_id in &exact_servers {
        let group = pending_groups.iter().find(|group| {
            neha::computer::computer_mcp_server_id(group.computer, &group.server) == *server_id
        });
        if let Some(group) = group {
            start_pending_computer_mcp_group(
                state,
                links,
                run,
                offered,
                group,
                &referred_names,
                &loaded_names,
                &needed_tools,
            )
            .await;
        }
    }
    // Only names still unresolved after the exact starts fall back to every
    // possible folded-name candidate; re-check resolution before each start.
    let mut fallback_names: Vec<String> = Vec::new();
    for name in referred_names
        .iter()
        .chain(gateway_referred_names.iter())
        .chain(loaded_names.iter())
    {
        push_unique(&mut fallback_names, name.clone());
    }
    for name in fallback_names {
        if offered.mcp.resolve(&name).is_some() {
            continue;
        }
        let candidates: Vec<_> = offered
            .mcp
            .pending_computer_groups_for_name(&name)
            .into_iter()
            .cloned()
            .collect();
        for group in candidates {
            if offered.mcp.resolve(&name).is_some() {
                break;
            }
            let still_pending = offered.mcp.pending_computer_groups().iter().any(|pending| {
                pending.computer == group.computer && pending.server == group.server
            });
            if !still_pending {
                continue;
            }
            start_pending_computer_mcp_group(
                state,
                links,
                run,
                offered,
                &group,
                &referred_names,
                &loaded_names,
                &needed_tools,
            )
            .await;
        }
    }
}

fn push_unique<T: PartialEq>(values: &mut Vec<T>, value: T) {
    if !values.contains(&value) {
        values.push(value);
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_pending_computer_mcp_group(
    state: neha_record::state::StateRef<'_>,
    links: &ComputerLinks,
    run: &neha_record::state::RunView,
    offered: &mut OfferedTools,
    group: &neha_bot::run::PendingComputerMcp,
    referred_names: &[String],
    loaded_names: &[String],
    needed_tools: &[(Id, String)],
) {
    let allowed = {
        let Ok(state_ref) = state.read() else {
            return;
        };
        let Some(bot) = state_ref.bots.get(&run.bot) else {
            return;
        };
        if neha_bot::computer_access::home_computer(run, bot) != group.computer {
            return;
        }
        if !neha_bot::computer_access::owner_watched_for_computer_mcp(&state_ref, run, run.acting) {
            return;
        }
        let Some(view) = state_ref.computers.get(&group.computer) else {
            return;
        };
        if !links.offers_computer_mcp(view, run.acting) {
            return;
        }
        if links
            .mcp_servers(group.computer)
            .iter()
            .all(|server| server.name != group.server)
        {
            return;
        }
        true
    };
    if !allowed {
        return;
    }
    match neha_bot::ports::BotLinksPort::mcp_list(links, group.computer, &group.server).await {
        Ok(tools) => {
            let exposed =
                neha_bot::run::computer_mcp_exposed_tools(group.computer, &group.server, tools);
            offered.mcp.extend_computer_server(group, exposed);
            // An approval-only resume has no recorded `load_tools` answer to
            // rebuild these schemas. Put only the tools this Run actually
            // loaded, called, or has on a resumable approval card into the
            // next request, and leave every `load_tools` answer's schema to
            // `restore_loaded_tools` so its recorded global order is
            // preserved exactly. Never inject an unreferenced tool from a
            // server past the loader bound.
            let server_id = neha::computer::computer_mcp_server_id(group.computer, &group.server);
            let server_names: HashSet<String> = offered
                .mcp
                .model_names_for_server(server_id)
                .into_iter()
                .collect();
            let loaded_set: HashSet<&str> = loaded_names.iter().map(String::as_str).collect();
            let mut wanted_names: Vec<String> = Vec::new();
            for name in referred_names {
                if server_names.contains(name)
                    && !loaded_set.contains(name.as_str())
                    && !wanted_names.contains(name)
                {
                    wanted_names.push(name.clone());
                }
            }
            for (server, tool) in needed_tools {
                if *server == server_id
                    && let Some(name) = offered.mcp.model_name(server_id, tool)
                    && !loaded_set.contains(name)
                    && !wanted_names.iter().any(|known| known == name)
                {
                    wanted_names.push(name.to_owned());
                }
            }
            // Only legacy direct `mcp__*` calls/approvals (never `call_mcp_tool`
            // gateway calls) restore direct `ToolSpec`s into top-level `tools[]`.
            for name in wanted_names {
                let spec = offered.mcp.resolve(&name).map(|tool| tool.spec());
                let Some(spec) = spec else {
                    continue;
                };
                if !offered.tools.iter().any(|known| known.name == spec.name) {
                    offered.tools.push(spec);
                }
            }
            offered
                .unavailable_mcps
                .retain(|mcp| mcp.server_name != group.server_name);
        }
        Err(_) => {
            // A failure is already recorded by the shared list task and
            // leaves this group pending; planning reports any tool the
            // record can no longer resolve from the retained catalog.
            tracing::warn!(
                target: "neha::runs",
                computer = %group.computer,
                server = %group.server,
                "a pending Computer MCP server could not start while resuming"
            );
        }
    }
}

/// Restores built-in on-demand group tools loaded in earlier Runs of the same
/// Compaction Window before replaying this Run's own `load_tools` answers.
async fn restore_window_builtins_for_resume(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    runtime: &neha_bot::runtime::SharedRuntime,
    run: &neha_record::state::RunView,
    offered: &mut OfferedTools,
) {
    if run.subagent.is_some() {
        return;
    }
    let cached_builtins = runtime
        .lock()
        .ok()
        .map(|guard| {
            guard
                .tool_windows
                .loaded_builtins_for(run.bot, run.chat, run.thread_id, run.acting)
        })
        .unwrap_or_default();
    let cutoff = store
        .reader()
        .compaction(run.chat, run.thread_id, run.bot)
        .await
        .ok()
        .flatten()
        .filter(|view| view.up_to_seq < run.started.unwrap_or(run.seq))
        .map_or(neha::seq::Seq::ZERO, |view| view.seq);
    neha_bot::run::restore_window_builtin_tools(
        state,
        run.bot,
        run.chat,
        run.thread_id,
        run.acting,
        run.id,
        cutoff,
        &cached_builtins,
        &offered.mcp,
        &mut offered.tools,
    );
}

/// Records the synthetic Computer MCP server and tool one resumable approval
/// card names.
fn note_resumed_computer_approval(
    approval: &neha_record::state::ApprovalView,
    exact_servers: &mut Vec<Id>,
    needed_tools: &mut Vec<(Id, String)>,
) {
    let Some(server) = approval
        .server
        .filter(|server| neha::computer::is_computer_mcp_server(*server))
    else {
        return;
    };
    push_unique(exact_servers, server);
    let identity = (server, approval.tool.clone());
    if !needed_tools.contains(&identity) {
        needed_tools.push(identity);
    }
}

/// Continues a run ready to resume after a settled wait (Approval, Question,
/// Credential request, or screen control) or crash recovery.
///
/// The reply, the call identifiers, and the completed actions come from the
/// record, so the Model continues where it stopped and no recorded action runs
/// again. A structure the record cannot resume fails the run instead of
/// guessing.
pub(crate) async fn resume_run(
    plane: &CommandPlane,
    deps: &RunDeps,
    run: &neha_record::state::RunView,
    recovered_at_control_request: bool,
) -> Result<Finished, ApiError> {
    let mut screen_lease_guard = crate::screens::RunScreenLeaseGuard::new(&plane.screens, run.id);
    let result = resume_run_inner(plane, deps, run, recovered_at_control_request).await;
    if matches!(result, Ok(Finished::SteersPending)) {
        screen_lease_guard.keep();
    }
    result
}

async fn resume_run_inner(
    plane: &CommandPlane,
    deps: &RunDeps,
    run: &neha_record::state::RunView,
    recovered_at_control_request: bool,
) -> Result<Finished, ApiError> {
    let store: &ProjectedStore = plane.store.as_ref();
    let state: neha_record::state::StateRef<'_> = &plane.state;
    let blobs_port: &dyn neha_bot::ports::BotBlobPort = deps.plane.blobs.as_ref();
    let picture_computer: &dyn neha_bot::ports::BotComputerPort = deps.plane.computer.as_ref();
    let instructions_only: bool = plane.config.skills.instructions_only;
    let secrets: &Secrets = &plane.secrets;
    let _events: &tokio::sync::broadcast::Sender<Arc<Event>> = &plane.events;
    let links: &ComputerLinks = &plane.links;
    let locks: &crate::commands::Locks = &plane.locks;
    let runs: &RunQueue = &plane.runs;
    let solo_local = plane.solo_local();
    if !plane.delegated_member_active(run.acting).await? {
        return Err(ApiError::forbidden(
            "the acting User is no longer a Member of this Space",
        ));
    }
    let owner = state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .bots
        .get(&run.bot)
        .map(|bot| bot.owner);
    if let Some(owner) = owner.filter(|owner| *owner != run.acting)
        && !plane.delegated_member_active(owner).await?
    {
        return Err(ApiError::forbidden(
            "the Bot owner's Account is disabled or has left the Space",
        ));
    }
    if run.quiet {
        let record = store.record();
        let pending = match resume_pending_with_billing(
            Some(record.as_ref()),
            state,
            deps.model.as_ref(),
            deps.plane.quota.as_ref(),
            deps.plane.expiry.clock().now(),
            run,
        )
        .await
        {
            Ok(pending) => pending,
            // A quiet check that cannot resume (a drained Computer, an
            // exhausted credit, or a Model it can no longer resolve) ends as a
            // failed Run. Letting the error leave this pump would stop the
            // Watcher for good and strand every later trigger behind it.
            Err(error) => {
                let events = fail_run(
                    store,
                    state,
                    run,
                    &format!("I could not continue my run: {error}"),
                    &error.to_string(),
                    runs,
                )
                .await?;
                return Ok(Finished::Completed(events));
            }
        };
        return finish_quiet_run(plane, deps, pending).await;
    }
    let latest_approval = store
        .reader()
        .latest_approvals_for_runs(&[run.id])
        .await
        .map_err(store_error)?
        .remove(&run.id);
    let vault_requests = store
        .reader()
        .vault_requests_for_run(run.id)
        .await
        .map_err(store_error)?;
    let resume_kind = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        neha_record::state::waits::classify_resume_with(
            &state,
            run,
            latest_approval.as_ref(),
            &vault_requests,
        )
    };
    if matches!(resume_kind, Some(ResumeKind::Resumable(_))) {
        // The run's Model is resolved once, before its tools are chosen: the
        // offer and the adapter must name the same Model.
        let pending = {
            let _commit = locks.provider_commit().await;
            let record = store.record();
            resume_pending_with_billing(
                Some(record.as_ref()),
                state,
                deps.model.as_ref(),
                deps.plane.quota.as_ref(),
                deps.plane.expiry.clock().now(),
                run,
            )
            .await
        };
        let mut pending = match pending {
            Ok(pending) => pending,
            Err(error) => {
                let events = fail_run(
                    store,
                    state,
                    run,
                    &format!("I could not continue my run: {error}"),
                    &error.to_string(),
                    runs,
                )
                .await?;
                return Ok(Finished::Completed(events));
            }
        };
        pending.allowed_origins = link_allowed_origins(plane);
        let deployment_oauth_clients =
            super::execution::deployment_oauth_clients_for_run(plane, run.bot, run.acting).await?;
        let bot_links: &dyn neha_bot::ports::BotLinksPort = deps.plane.links.as_ref();
        let screens_for_run = screens_offered(state, &pending, bot_links);
        let webhook_triggers = deps
            .plane
            .flags
            .is_enabled(neha::flags::FeatureFlag::WebhookTriggers, run.acting);
        let channel_plain_text = store
            .channels()
            .channel_run_origin(run.id)
            .await
            .ok()
            .flatten()
            .is_some();
        let mut offered = offered_tools_with(
            state,
            store.backend(),
            plane.config.policy.security.clone(),
            &plane.oauth,
            &deployment_oauth_clients,
            Some(&plane.mcp_tools),
            secrets,
            run.bot,
            run.acting,
            instructions_only,
            solo_local,
            screens_for_run,
            Some(run.chat),
            Some(run.id),
            Some(bot_links),
            super::execution::existing_run_token(plane, run.id).as_deref(),
            pending.model.context_limit,
            webhook_triggers,
            Some(channel_plain_text),
        )
        .await;
        super::execution::offer_subagent_tools(&mut offered, run.subagent, run.origin);
        // A resumed step can name a granted Computer or transfer_file; the
        // first turn offered those, and the replay must offer the same set.
        // This also puts the `computer` argument on the catalog's `document`
        // group, so the loaded document schemas restored below carry it.
        super::execution::offer_multi_computer_tools(&mut offered, state, run.id, run.bot);
        ensure_resumed_computer_mcp_tools(
            store,
            state,
            links,
            run,
            latest_approval.as_ref(),
            &mut offered,
        )
        .await;
        Box::pin(restore_window_builtins_for_resume(
            store,
            state,
            &deps.plane.runtime,
            run,
            &mut offered,
        ))
        .await;
        restore_loaded_tools(state, run.id, &offered.mcp, &mut offered.tools);
        if offered
            .tools
            .iter()
            .any(|spec| spec.name == neha_loop::tools::CALL_MCP_TOOL)
        {
            offered.mcp.set_gateway_forced(true);
        }
        // The Model adapter decides whether a replayed picture may reach the
        // Provider, for live and recovered results alike.
        let pictures = replay_pictures(blobs_port, picture_computer, run).await;
        let yielded_run = plane.worker_runtime.as_deref().and_then(|worker| {
            worker.yielded_run_for_conversation(run.chat, run.bot, run.thread_id)
        });
        let hosted_availability = super::execution::hosted_computer_availability(plane, &pending);
        let (history, history_cursors, resume, base_usage) = match prepare_resume(
            store,
            state,
            run,
            &offered.mcp,
            &pictures,
            yielded_run,
            &link_allowed_origins(plane),
            hosted_availability,
        )
        .await
        {
            Ok(plan) => plan,
            Err(error) => {
                eprintln!("neha: cannot resume run {}: {error}", run.id);
                let events = fail_resume(store, state, run, runs).await?;
                return Ok(Finished::Completed(events));
            }
        };
        let mut resume = Some(resume);
        load_resume_continuation(store.backend(), run.id, &mut resume).await?;
        let Some(resume) = resume else {
            return Err(ApiError::internal("the resumed step is missing"));
        };
        return Box::pin(finish_run_with(
            plane,
            deps,
            FinishInput {
                pending,
                history,
                history_cursors,
                continuation: None,
                resume: Some(resume),
                base_usage,
                recovery: None,
                attempted: std::sync::Arc::new(AtomicBool::new(false)),
                offered,
                meter: None,
                channel_plain_text,
                memory_cutoff_seq: None,
                yielded_run,
            },
        ))
        .await;
    }
    let recovering =
        matches!(resume_kind, Some(ResumeKind::Recovering)) || recovered_at_control_request;
    if !recovering {
        tracing::warn!(
            target: "neha::runs",
            event = "run.resume.failed",
            run_id = %run.id,
            reason = "not_resumable",
            "run is not resumable"
        );
        let events = fail_resume(store, state, run, runs).await?;
        return Ok(Finished::Completed(events));
    }
    // A run whose final answer the record already holds finishes without a
    // Model, so a missing Model is only an error for a run that continues.
    let pending = {
        let _commit = locks.provider_commit().await;
        let record = store.record();
        resume_pending_with_billing(
            Some(record.as_ref()),
            state,
            deps.model.as_ref(),
            deps.plane.quota.as_ref(),
            deps.plane.expiry.clock().now(),
            run,
        )
        .await
    };
    let deployment_oauth_clients =
        super::execution::deployment_oauth_clients_for_run(plane, run.bot, run.acting).await?;
    let bot_links: &dyn neha_bot::ports::BotLinksPort = deps.plane.links.as_ref();
    let screens_for_run = pending
        .as_ref()
        .map_or(neha_bot::run::ScreenOffer::NONE, |pending| {
            screens_offered(state, pending, bot_links)
        });
    let webhook_triggers = deps
        .plane
        .flags
        .is_enabled(neha::flags::FeatureFlag::WebhookTriggers, run.acting);
    let channel_plain_text = store
        .channels()
        .channel_run_origin(run.id)
        .await
        .ok()
        .flatten()
        .is_some();
    let mut recovered_offered = offered_tools_with(
        state,
        store.backend(),
        plane.config.policy.security.clone(),
        &plane.oauth,
        &deployment_oauth_clients,
        Some(&plane.mcp_tools),
        secrets,
        run.bot,
        run.acting,
        instructions_only,
        solo_local,
        screens_for_run,
        Some(run.chat),
        Some(run.id),
        Some(bot_links),
        super::execution::existing_run_token(plane, run.id).as_deref(),
        pending
            .as_ref()
            .map_or(0, |pending| pending.model.context_limit),
        webhook_triggers,
        Some(channel_plain_text),
    )
    .await;
    super::execution::offer_subagent_tools(&mut recovered_offered, run.subagent, run.origin);
    // The recovered Run keeps the multi-Computer offer its first turn had, so
    // the document schemas `restore_loaded_tools` rebuilds below take the
    // `computer` argument exactly as they did when the Run loaded them.
    super::execution::offer_multi_computer_tools(&mut recovered_offered, state, run.id, run.bot);
    ensure_resumed_computer_mcp_tools(
        store,
        state,
        links,
        run,
        latest_approval.as_ref(),
        &mut recovered_offered,
    )
    .await;
    Box::pin(restore_window_builtins_for_resume(
        store,
        state,
        &deps.plane.runtime,
        run,
        &mut recovered_offered,
    ))
    .await;
    restore_loaded_tools(
        state,
        run.id,
        &recovered_offered.mcp,
        &mut recovered_offered.tools,
    );
    if recovered_offered
        .tools
        .iter()
        .any(|spec| spec.name == neha_loop::tools::CALL_MCP_TOOL)
    {
        recovered_offered.mcp.set_gateway_forced(true);
    }
    let pictures = replay_pictures(blobs_port, picture_computer, run).await;
    let hosted_availability = pending.as_ref().map_or_else(
        |_| {
            super::execution::hosted_computer_availability_for_run(
                plane.worker_runtime.as_deref(),
                state,
                run,
            )
        },
        |pending| super::execution::hosted_computer_availability(plane, pending),
    );
    let mut recovery = match prepare_recovery(
        store,
        state,
        run,
        &recovered_offered.mcp,
        &pictures,
        &link_allowed_origins(plane),
        hosted_availability,
    )
    .await
    {
        Ok(plan) => plan,
        Err(error) => {
            tracing::warn!(
                target: "neha::runs",
                event = "run.recover.failed",
                run_id = %run.id,
                error_message = scrub_error(&error.to_string()).as_str(),
                "cannot recover run"
            );
            let text = format!("I could not continue after the interruption: {error}");
            let events = fail_run_with_code(
                store,
                state,
                run,
                &text,
                &text,
                Some(neha::model::RunFailureCode::Interrupted),
                runs,
            )
            .await?;
            return Ok(Finished::Completed(events));
        }
    };
    loop {
        match recovery {
            RecoveryPlan::Final {
                text,
                succeeded,
                usage,
                record_step,
                reply_usage,
            } => {
                #[cfg(any(test, feature = "test-support"))]
                neha_bot::run::pause_recovered_final(run.bot).await;
                match finish_recovered_final(
                    store,
                    state,
                    run,
                    text,
                    succeeded,
                    usage,
                    record_step,
                    reply_usage,
                    runs,
                    deps.plane.host.as_ref(),
                )
                .await?
                {
                    Finished::SteersPending => {
                        // A steer landed after the plan was made. Replan from the
                        // record under the new state: the answer is a completed
                        // step now, and the Run continues to read the Message.
                        let current = state
                            .read()
                            .map_err(|_| ApiError::internal("state lock"))?
                            .runs
                            .get(&run.id)
                            .cloned()
                            .ok_or_else(|| ApiError::internal("the run is gone"))?;
                        let pictures =
                            replay_pictures(blobs_port, picture_computer, &current).await;
                        let hosted_availability = pending.as_ref().map_or_else(
                            |_| {
                                super::execution::hosted_computer_availability_for_run(
                                    plane.worker_runtime.as_deref(),
                                    state,
                                    &current,
                                )
                            },
                            |pending| {
                                super::execution::hosted_computer_availability(plane, pending)
                            },
                        );
                        recovery = match prepare_recovery(
                            store,
                            state,
                            &current,
                            &recovered_offered.mcp,
                            &pictures,
                            &link_allowed_origins(plane),
                            hosted_availability,
                        )
                        .await
                        {
                            Ok(RecoveryPlan::Continue(plan)) => RecoveryPlan::Continue(plan),
                            Ok(_) => {
                                return Err(ApiError::internal(
                                    "a steered recovered run was planned as final",
                                ));
                            }
                            Err(error) => {
                                let text =
                                    format!("I could not continue after the interruption: {error}");
                                let events = fail_run_with_code(
                                    store,
                                    state,
                                    &current,
                                    &text,
                                    &text,
                                    Some(neha::model::RunFailureCode::Interrupted),
                                    runs,
                                )
                                .await?;
                                return Ok(Finished::Completed(events));
                            }
                        };
                        continue;
                    }
                    finished => return Ok(finished),
                }
            }
            RecoveryPlan::Continue(plan) => {
                let ContinuePlan {
                    next_step,
                    history,
                    history_cursors,
                    mut resume,
                    base_usage,
                    unknown,
                } = *plan;
                let mut continuation = None;
                if let Some(waiting) = resume.as_mut() {
                    if let Some(state) = store
                        .continuation(run.id, waiting.step)
                        .await
                        .map_err(store_error)?
                    {
                        waiting.continuation = Some(state);
                    }
                } else if unknown.is_none()
                    && next_step > 1
                    && let Some(state) = store
                        .continuation(run.id, next_step - 1)
                        .await
                        .map_err(store_error)?
                {
                    continuation = Some(state);
                }
                let mut pending = match pending {
                    Ok(pending) => pending,
                    Err(error) => {
                        let events = fail_run(
                            store,
                            state,
                            run,
                            &format!("I could not continue my run: {error}"),
                            &error.to_string(),
                            runs,
                        )
                        .await?;
                        return Ok(Finished::Completed(events));
                    }
                };
                pending.allowed_origins = link_allowed_origins(plane);
                return Box::pin(finish_run_with(
                    plane,
                    deps,
                    FinishInput {
                        pending,
                        history,
                        history_cursors,
                        continuation,
                        resume,
                        base_usage,
                        recovery: Some((next_step, unknown)),
                        attempted: std::sync::Arc::new(AtomicBool::new(false)),
                        // The plan named every call with this catalog; the
                        // resumed loop uses the same one instead of discovering
                        // again.
                        offered: recovered_offered,
                        meter: None,
                        channel_plain_text,
                        memory_cutoff_seq: None,
                        yielded_run: None,
                    },
                ))
                .await;
            }
        }
    }
}

/// Builds recovery history from the rows in its projected snapshot.
fn recovery_input_from_snapshot<'a>(
    snapshot: HistorySnapshot,
    state: &State,
    run: &neha_record::state::RunView,
    mcp: &'a McpCatalog,
    prerequisite_evidence: &HashMap<Id, neha_bot::run::PrerequisiteEvidence>,
) -> RecoveryInput<'a> {
    let (history, history_cursors) = if run.subagent.is_some() {
        (subagent_history_from_snapshot(&snapshot, run), Vec::new())
    } else {
        (
            history_messages_from_snapshot(
                &snapshot,
                state,
                Some(run.message),
                prerequisite_evidence,
            ),
            neha_bot::run::history_cursors_from_snapshot(&snapshot, Some(run.message)),
        )
    };
    RecoveryInput {
        history,
        history_cursors,
        snapshot,
        mcp,
    }
}

/// Rebuilds the Messages and the [`Resume`] one waiting run continues from.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_resume(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &neha_record::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
    yielded_run: Option<Id>,
    allowed_origins: &[String],
    hosted_computer_availability: neha_bot::run::HostedComputerAvailability,
) -> Result<
    (
        Vec<neha_loop::Message>,
        Vec<neha_bot::run::HistoryCursor>,
        Resume,
        neha::usage::Usage,
    ),
    ApiError,
> {
    let prerequisite_evidence =
        neha_bot::run::load_prerequisite_evidence(store.backend(), state, run.id).await;
    let run_approvals = store
        .reader()
        .approvals_for_run(run.id)
        .await
        .map_err(store_error)?;
    let run_vault_requests = store
        .reader()
        .vault_requests_for_run(run.id)
        .await
        .map_err(store_error)?;
    let (mut input, run, memory_window) = {
        let (snapshot, state_guard) = load_history_snapshot(store, state, run.id).await?;
        let run = state_guard
            .runs
            .get(&run.id)
            .cloned()
            .ok_or_else(|| ApiError::internal("the Run is gone"))?;
        let memory_window = if run.subagent.is_some() {
            None
        } else {
            neha_bot::run::history_memory_window(&snapshot, Some(run.message))
        };
        let input =
            recovery_input_from_snapshot(snapshot, &state_guard, &run, mcp, &prerequisite_evidence);
        (input, run, memory_window)
    };
    if run.subagent.is_none() {
        let interrupted_context = Box::pin(neha_bot::run::load_interrupted_context(
            store.backend(),
            &input.snapshot,
            yielded_run,
        ))
        .await;
        neha_bot::run::apply_interrupted_context(
            &mut input.history,
            &input.history_cursors,
            memory_window,
            &interrupted_context,
        );
        let task_context = Box::pin(neha_bot::run::load_task_context(
            store.backend(),
            &input.snapshot,
        ))
        .await;
        let current_progress = Box::pin(neha_bot::run::load_current_progress(
            store.backend(),
            state,
            &input.snapshot,
        ))
        .await;
        neha_bot::run::append_task_context(&mut input.history, task_context.as_deref());
        neha_bot::run::append_current_progress(&mut input.history, current_progress.as_deref());
        neha_bot::run::append_hosted_computer_availability(
            &mut input.history,
            hosted_computer_availability,
        );
        let referenced_threads = Box::pin(neha_bot::run::load_referenced_threads_note(
            store.backend(),
            state,
            &input.snapshot,
            allowed_origins,
        ))
        .await?;
        neha_bot::run::append_referenced_threads_note(
            &mut input.history,
            referenced_threads.as_deref(),
        );
        // A waiting Run already read its prior tool traces in the request that
        // entered the wait; rebuilding the same base history keeps its prefix.
        let prior_tool_traces = Box::pin(neha_bot::run::load_prior_tool_traces(
            store.backend(),
            &input.snapshot,
        ))
        .await;
        let inserted_taint = if !prior_tool_traces.is_empty() {
            let state_guard = state
                .read()
                .map_err(|_| ApiError::internal("state lock poisoned"))?;
            let taint = neha_bot::run::insert_prior_tool_traces(
                &mut input.history,
                &input.history_cursors,
                memory_window.is_some_and(|window| window.has_summary),
                &input.snapshot,
                &prior_tool_traces,
                &state_guard,
                mcp,
            );
            drop(state_guard);
            taint
        } else {
            neha_record::state::taint::RunTaint::default()
        };
        neha_bot::run::inherit_run_taint(state, run.id, inserted_taint);
    }
    let state_guard = state
        .read()
        .map_err(|_| ApiError::internal("state lock poisoned"))?;
    Ok(neha_bot::run::plan_resume_with(
        &state_guard,
        &run,
        &run_approvals,
        &run_vault_requests,
        input,
        pictures,
    )?)
}

/// Plans how one run this Space start found interrupted continues.
pub(crate) async fn prepare_recovery(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &neha_record::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
    allowed_origins: &[String],
    hosted_computer_availability: neha_bot::run::HostedComputerAvailability,
) -> Result<RecoveryPlan, String> {
    prepare_recovery_snapshot(
        store,
        state,
        run,
        mcp,
        pictures,
        allowed_origins,
        hosted_computer_availability,
    )
    .await
}

#[cfg(test)]
pub(crate) fn recovery_input<'a>(
    state: &State,
    run: &neha_record::state::RunView,
    mcp: &'a McpCatalog,
) -> RecoveryInput<'a> {
    let replay = neha_record::state::ReplayState::from_snapshot(
        state.clone(),
        neha_record::state::ColdSnapshot::default(),
    );
    let snapshot = HistorySnapshot::from_state(HistoryRequest::for_run(run, state), &replay);
    recovery_input_from_snapshot(snapshot, state, run, mcp, &HashMap::new())
}

/// Rebuilds the Messages and the [`Resume`] one waiting run continues from,
/// with a complete replay oracle for cold Vault request rows.
#[cfg(test)]
pub(crate) fn prepare_resume_replay_for_test(
    state: &neha_record::state::ReplayState,
    run: &neha_record::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<
    (
        Vec<neha_loop::Message>,
        Vec<neha_bot::run::HistoryCursor>,
        Resume,
        neha::usage::Usage,
    ),
    neha_bot::error::BotError,
> {
    let snapshot = HistorySnapshot::from_state(HistoryRequest::for_run(run, state.hot()), state);
    let input = recovery_input_from_snapshot(snapshot, state.hot(), run, mcp, &HashMap::new());
    plan_resume(state, run, input, pictures)
}

#[cfg(test)]
pub(crate) fn prepare_recovery_for_test(
    state: neha_record::state::StateRef<'_>,
    run: &neha_record::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let state = state.read().map_err(|_| "the state is locked".to_owned())?;
    let replay = neha_record::state::ReplayState::from_snapshot(
        (*state).clone(),
        neha_record::state::ColdSnapshot::default(),
    );
    let snapshot = HistorySnapshot::from_state(HistoryRequest::for_run(run, &state), &replay);
    let input = recovery_input_from_snapshot(snapshot, &state, run, mcp, &HashMap::new());
    plan_recovery(&replay, run, input, pictures)
}

/// Rebuilds the recovery plan from a complete replay projection.
#[cfg(test)]
pub(crate) fn prepare_recovery_replay_for_test(
    state: &neha_record::state::ReplayState,
    run: &neha_record::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let snapshot = HistorySnapshot::from_state(HistoryRequest::for_run(run, state.hot()), state);
    let input = recovery_input_from_snapshot(snapshot, state.hot(), run, mcp, &HashMap::new());
    plan_recovery(state, run, input, pictures)
}

/// Records a recovered action with the command-side runtime's scrubber.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_recovered_action(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    action: &neha_record::state::ActionView,
    output: String,
    error: Option<String>,
    status: RecordedActionStatus,
    scrubbed: Scrubbed,
) -> Result<(), neha_bot::error::BotError> {
    record_recovered_action_with(
        store, state, pending, action, output, error, status, scrubbed,
    )
    .await
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind};
    use neha_record::state::RunStatus;
    use serde_json::json;

    use super::*;

    /// A quiet Watcher check whose approval was answered while Compute no
    /// longer admits it ends as a failed Run. `resume_run` returning the error
    /// would end the Bot's pump, so every later Watcher trigger would be
    /// stranded behind it.
    #[tokio::test]
    async fn a_quiet_resume_that_cannot_start_ends_the_run_instead_of_the_pump() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let mut bot = crate::commands::fixtures::bot_view();
        bot.owner = owner;
        let chat = neha_record::state::ChatView {
            id: Id::new(),
            owner,
            bot: bot.id,
            status: neha_record::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
            work_plan: None,
            work_plan_summary: None,
        };
        bot.chat = chat.id;
        let mut run = crate::commands::fixtures::run_view(None);
        run.bot = bot.id;
        run.chat = chat.id;
        run.acting = owner;
        run.quiet = true;
        // The quiet check owns no client command to settle.
        run.settles_command = false;
        run.status = neha_record::state::RunStatus::Waiting;
        let chat_id = chat.id;
        {
            let mut state = space.state.write().unwrap();
            state.bots.insert(bot.id, bot);
            state.chats.insert(chat_id, chat);
            state.runs.insert(run.id, run.clone());
        }

        // The Space has no Model the quiet check could continue with, which
        // is exactly the start-time refusal the old code propagated.
        let finished = resume_run(&space.plane, space.deps(), &run, false)
            .await
            .expect("a quiet resume that cannot start must not stop the pump");

        assert!(
            matches!(finished, Finished::Completed(ref events) if !events.is_empty()),
            "the Run ends with its failure events"
        );
        // A terminal Run leaves Hot State for the projected record.
        let stored = space
            .plane
            .store
            .reader()
            .run_by_id(run.id)
            .await
            .unwrap()
            .expect("the Run stays in the record");
        assert_eq!(stored.status, neha_record::state::RunStatus::Failed);
        assert!(
            stored
                .error
                .as_deref()
                .is_some_and(|error| error.contains("default Model")),
            "the failure names why the check could not start: {:?}",
            stored.error
        );
        assert!(
            space
                .plane
                .store
                .reader()
                .messages_after(chat_id, None, neha::seq::Seq::ZERO, None)
                .await
                .unwrap()
                .is_empty(),
            "a quiet check never posts its failure to the Chat"
        );
    }

    /// Path 2 (a recovering Run whose recorded action cannot be verified)
    /// writes a fixed failure sentence whose prefix the SQL cold read decodes
    /// back to the `interrupted` class; the projection keeps no error_code
    /// column, so a bare error would silently lose the class on reload.
    #[tokio::test]
    async fn a_recovery_that_cannot_plan_keeps_the_interrupted_class_through_cold_read() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let user = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let run = Id::new();
        let command = Id::new();
        let action = Id::new();
        space
            .record(
                command,
                "seed-recovering-shell",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(user),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(user),
                        json!({
                            "computer": computer,
                            "owner": user,
                            "kind": "managed",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(user),
                        json!({
                            "bot": bot,
                            "owner": user,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(user),
                        json!({"chat": chat, "owner": user, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(user),
                        json!({"message": message, "chat": chat, "text": "hello", "run": run}),
                    ),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "message": message,
                            "command": command,
                        }),
                    )
                    .acting(user),
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "step": 1,
                            "content": null,
                            "calls": [{
                                "call": "call-1",
                                "tool": "shell",
                                "arguments": {"command": "echo hi"},
                                "refused": null,
                            }],
                            "usage": null,
                        }),
                    )
                    .acting(user),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "action": action,
                            "run": run,
                            "step": 1,
                            "tool": "shell",
                            "arguments": {"command": "echo hi"},
                        }),
                    )
                    .acting(user),
                ],
                json!({}),
            )
            .await;
        let run_view = space
            .state
            .read()
            .unwrap()
            .runs
            .get(&run)
            .cloned()
            .expect("the seeded recovering Run");
        space.state.write().unwrap().mark_recovered(run);

        let finished = resume_run(&space.plane, space.deps(), &run_view, false)
            .await
            .expect("the unverifiable recovery ends as a failed Run");
        assert!(
            matches!(finished, Finished::Completed(ref events) if !events.is_empty()),
            "the recovery ends with its failure events"
        );
        let snapshot = space
            .plane
            .store
            .reader()
            .run_snapshot(run)
            .await
            .unwrap()
            .expect("the failed Run is in the record");
        assert_eq!(snapshot.run.status, RunStatus::Failed);
        assert_eq!(
            snapshot.run.error.as_deref(),
            Some(
                "I could not continue after the interruption: step 1's shell action never returned and cannot be verified"
            )
        );
        assert_eq!(
            snapshot.run.error_code.as_deref(),
            Some("interrupted"),
            "the SQL cold read derives the interrupted class from the fixed sentence"
        );
    }
}
