//! Hydrates Hot [`State`] from validated `space_entities` and authoritative
//! projection rows.
//!
//! This reconstructs every Hot control-plane and active-run collection without
//! reading event history or CBOR snapshots. Historical collections (`messages`,
//! `files`, `pages`, `group_threads`, `compactions`, `standing_firings`, and
//! terminal `runs`) stay empty and are served from the SQL projection tables.

use std::collections::{BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    ComputerSharing, GroupMemberRef, GroupRole, PlanEntry, RunReply, RunStatus, SkippedCall,
    SshComputerConfig,
};
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::projection::{HotProjectionRows, StoredEntityRow};
use crate::state::{
    AccessView, ActionView, BoardView, BotView, ChatStatus, ChatView, ComputerView,
    GroupMemberView, GroupView, McpServerView, ModelView, PluginView, ProviderView, QuestionView,
    RuleView, RunUsage, RunView, SkillView, StandingWorkView, State, StateCollections as _,
    StepView, UserView, VaultView,
};

use super::dto::{
    ActionDto, ENTITY_DTO_VERSION, EntityKindName, EntityPayload, RunAnswerKind, StepDto,
};

/// Builds the durable view one recorded Computer describes.
///
/// Event replay and Hot hydration both reconstruct a Computer from the values
/// the record holds, so this function is the one place that decides what each
/// kind serves. It fails closed when the SSH settings disagree with the kind:
/// an SSH Computer always records them, and no other kind does.
#[allow(clippy::too_many_arguments)]
pub fn recorded_computer(
    id: Id,
    owner: Id,
    kind: String,
    workspace: String,
    name: String,
    sharing: ComputerSharing,
    space: bool,
    ssh: Option<SshComputerConfig>,
    execution_policy: Option<neha::record::LocalExecutionPolicy>,
    screen_geometry: Option<neha::record::ScreenGeometry>,
) -> Result<ComputerView, &'static str> {
    let ssh = match (kind.as_str(), ssh) {
        ("ssh", Some(config)) => Some(config),
        ("ssh", None) => return Err("an SSH Computer records its connection settings"),
        (_, None) => None,
        (_, Some(_)) => return Err("only an SSH Computer records SSH settings"),
    };
    let local = kind == "local";
    let ssh_kind = kind == "ssh";
    let sandboxed = match kind.as_str() {
        "hosted" => Some(true),
        "ssh" => Some(false),
        _ => None,
    };
    Ok(ComputerView {
        id,
        owner,
        kind,
        online: true,
        workspace,
        name,
        sharing,
        space,
        screen_geometry,
        // Pairing is a live credential fact; the record never holds it.
        paired: None,
        // The record does not know how this Space runs Hosted Computers or
        // which screen a machine can serve; the view overlays both.
        screen: false,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: None,
        app_control: false,
        permissions: Vec::new(),
        mcp_servers: None,
        mcp_error: None,
        // The record does not know a worker's runtime phase either.
        asleep: false,
        starting: false,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        // A Local Computer declares what it serves at its handshake; a Hosted
        // Computer serves neither grants nor full access, and neither does an
        // SSH Computer, whose host has no Neha to fence a folder.
        supports_grants: local,
        supports_full_access: local,
        // An SSH Computer names a default remote directory, so a Run may pick
        // one there; a Hosted Computer works only in its Workspace.
        supports_cwd: local || ssh_kind,
        // A hydrated snapshot may predate the removal of Paused; the view it
        // feeds never exposes the retired value.
        execution_policy: execution_policy.map(neha::record::LocalExecutionPolicy::effective),
        path_style: Default::default(),
        // A Hosted Computer always runs in the Space's own sandbox. An SSH
        // Computer runs actions as the remote user, with no fence at all.
        sandboxed,
        home_bots: Vec::new(),
        granted_bots: Vec::new(),
        ssh,
        ssh_status: None,
    })
}

/// Reconstructs Hot [`State`] from a trusted Space's `space_entities` and Hot
/// projection rows.
///
/// Fails closed if any row has an unknown kind, wrong DTO version, invalid
/// identity/security invariants, missing singleton `space_settings`, terminal
/// `active_run`, orphaned Run child row, or corrupt/mismatched Hot projection row.
#[cfg(any(test, feature = "test-support"))]
pub fn hydrate_hot_state(
    rows: &[StoredEntityRow],
    hot_projections: &HotProjectionRows,
) -> Result<State, String> {
    hydrate_hot_state_checked(rows, hot_projections, None)
}

/// Validates and reconstructs Hot [`State`] from `space_entities` and
/// authoritative Hot projection rows in a single pass.
///
/// When `max_updated_seq` is supplied (the certified `projection_seq` /
/// `last_seq`), any row whose cursor exceeds it fails validation so the caller
/// rebuilds from seq0 instead of trusting ahead-of-cursor rows.
pub fn hydrate_hot_state_checked(
    rows: &[StoredEntityRow],
    hot_projections: &HotProjectionRows,
    max_updated_seq: Option<Seq>,
) -> Result<State, String> {
    let invalid = |kind: &str, id: &str, reason: String| {
        format!("required entity {kind} {id} is unreadable: {reason}")
    };

    let mut state = State::default();
    let mut settings_count = 0usize;
    let mut roster_watermark: Option<neha::seq::Seq> = None;
    let mut active_runs = BTreeSet::new();

    // Vec-backed collections with explicit ordinals.
    let mut rules: Vec<(u32, RuleView)> = Vec::new();
    let mut skills: Vec<(u32, SkillView)> = Vec::new();
    let mut mcps: Vec<(u32, McpServerView)> = Vec::new();
    let mut plugins: Vec<(u32, PluginView)> = Vec::new();
    let mut vault: Vec<(u32, VaultView)> = Vec::new();

    // Run child collections assembled after all ActiveRuns are decoded so row
    // order in `space_entities` never matters.
    let mut run_replies: HashMap<Id, Vec<(u32, RunReply)>> = HashMap::new();
    let mut run_steers: HashMap<Id, Vec<(u32, Id)>> = HashMap::new();
    let mut wait_skips: HashMap<Id, Vec<(u32, SkippedCall)>> = HashMap::new();
    let mut child_runs: Vec<(&StoredEntityRow, Id)> = Vec::new();

    for row in rows {
        if let Some(last_seq) = max_updated_seq
            && row.updated_seq > last_seq.as_i64()
        {
            return Err(invalid(
                &row.kind,
                &row.entity_id,
                "updated_seq is ahead of projection_seq".to_owned(),
            ));
        }
        // Retired hot collections and canonical Batch 1 core entities (hydrated
        // from their dedicated SQL tables via `hot_projections`) remain ignored
        // in `space_entities` so existing Spaces and N-1 rolling-upgrade
        // writers hydrate cleanly without bumping the manifest version.
        if matches!(
            row.kind.as_str(),
            "mcp_call"
                | "standing_admission"
                | "memory"
                | "vault_request"
                | "vault_use"
                | "bot"
                | "computer"
                | "computer_grant"
                | "chat"
                | "group"
                | "board"
                | "standing_work"
        ) {
            continue;
        }
        let kind = EntityKindName::parse(&row.kind)
            .ok_or_else(|| invalid(&row.kind, &row.entity_id, "unknown entity kind".to_owned()))?;
        let version = u16::try_from(row.dto_version).map_err(|_| {
            invalid(
                &row.kind,
                &row.entity_id,
                "DTO version is out of range".to_owned(),
            )
        })?;
        if version != ENTITY_DTO_VERSION {
            return Err(invalid(
                &row.kind,
                &row.entity_id,
                format!("DTO version {version} is not {ENTITY_DTO_VERSION}"),
            ));
        }
        let payload = EntityPayload::decode(kind, &row.entity_id, version, &row.data_json)
            .map_err(|error| invalid(&row.kind, &row.entity_id, error.to_string()))?;

        match payload {
            EntityPayload::SpaceSettings(dto) => {
                settings_count += 1;
                if let Some(seq) = neha::seq::Seq::from_i64(row.updated_seq)
                    && seq > neha::seq::Seq::ZERO
                {
                    roster_watermark = Some(roster_watermark.map_or(seq, |cur| cur.max(seq)));
                }
                state.default_thinking = dto.default_thinking;
                state.review_model = dto.review_model;
                state.welcome_bot_setting = dto.welcome_bot_setting;
                state.standing_work_paused = dto.standing_work_paused;
                state.allow_personal_providers_setting = dto.allow_personal_providers_setting;
                state.desktop_quotas = dto.desktop_quotas;
                state.used_bot_workspace_dirs = dto
                    .used_bot_workspace_dirs
                    .into_iter()
                    .map(|directory| directory.to_ascii_lowercase())
                    .collect();
                state.user_order = dto.user_order;
                state.computer_order = dto.computer_order;
                state.group_order = dto.group_order;
            }
            EntityPayload::User(dto) => {
                if let Some(seq) = neha::seq::Seq::from_i64(row.updated_seq)
                    && seq > neha::seq::Seq::ZERO
                {
                    roster_watermark = Some(roster_watermark.map_or(seq, |cur| cur.max(seq)));
                }
                let view = UserView::from(dto);
                state.users.insert(view.id, view);
            }
            EntityPayload::Bot(_)
            | EntityPayload::Computer(_)
            | EntityPayload::Chat(_)
            | EntityPayload::Group(_) => {}
            EntityPayload::Provider(dto) => {
                let view = ProviderView::from(dto);
                state.providers.insert(view.id, view);
            }
            EntityPayload::Model(dto) => {
                let view = ModelView::from(*dto);
                state.models.insert(view.id, view);
            }
            EntityPayload::Rule(dto) => {
                let ordinal = dto.ordinal;
                rules.push((ordinal, RuleView::from(dto)));
            }
            EntityPayload::Skill(dto) => {
                let ordinal = dto.ordinal;
                skills.push((ordinal, SkillView::from(dto)));
            }
            EntityPayload::McpServer(dto) => {
                let ordinal = dto.ordinal;
                mcps.push((ordinal, McpServerView::from(dto)));
            }
            EntityPayload::Plugin(dto) => {
                let ordinal = dto.ordinal;
                plugins.push((ordinal, PluginView::from(dto)));
            }
            EntityPayload::VaultEntry(dto) => {
                let ordinal = dto.ordinal;
                vault.push((ordinal, VaultView::from(dto)));
            }
            EntityPayload::Memory(_) | EntityPayload::Board(_) => {}
            EntityPayload::ActiveRun(dto) => {
                if !dto.status.is_active() {
                    return Err(invalid(
                        &row.kind,
                        &row.entity_id,
                        "a terminal run is stored as active".to_owned(),
                    ));
                }
                let run_id = dto.id;
                active_runs.insert(run_id);
                if let Some(note) = dto.resume_note {
                    state.resume_notes.insert(run_id, note);
                }
                if dto.handoff {
                    state.handoff_runs.insert(run_id);
                }
                if let Some(since) = dto.handoff_since {
                    state.handoff_since.insert(run_id, since);
                }
                if dto.handoff_observed {
                    state.handoff_observed.insert(run_id);
                }
                if let Some(observation) = dto.run_observation {
                    state.insert_run_observation(run_id, observation);
                }
                if let Some(decision) = dto.run_decision {
                    state.insert_run_decision(run_id, decision);
                }
                if dto.observation_required {
                    state.insert_observation_required(run_id);
                }
                if dto.attended {
                    state.attended_runs.insert(run_id);
                }
                if dto.handed_off {
                    state.handed_off_runs.insert(run_id);
                }
                if dto.addressed_by_steer {
                    state.addressed_by_steer_runs.insert(run_id);
                }
                if dto.usage_total.is_some()
                    || !dto.usage_replies.is_empty()
                    || !dto.usage_steps.is_empty()
                {
                    *state.run_usage_ledger_entry(run_id) = RunUsage {
                        total: dto.usage_total.unwrap_or_default(),
                        replies: dto.usage_replies.into_iter().collect(),
                        steps: dto.usage_steps.into_iter().collect(),
                    };
                }
                if let Some(context_seq) = dto.message_app_context_seq
                    && !dto.message_app_context.is_empty()
                {
                    state
                        .run_app_contexts
                        .insert(run_id, (context_seq, dto.message_app_context));
                }
                if let Some(last_activity) = dto.last_activity {
                    state.run_activity.insert(run_id, last_activity);
                }
                let view = RunView {
                    id: dto.id,
                    chat: dto.chat,
                    bot: dto.bot,
                    acting: dto.acting,
                    command: dto.command,
                    settles_command: dto.settles_command,
                    allow_silent: dto.allow_silent,
                    origin: dto.origin,
                    standing_work: dto.standing_work,
                    quiet: dto.quiet,
                    standing_command: dto.standing_command,
                    standing_interval: dto.standing_interval,
                    standing_generation: dto.standing_generation,
                    standing_scheduled_at: dto.standing_scheduled_at,
                    standing_manual: dto.standing_manual,
                    standing_instruction: dto.standing_instruction,
                    session_time_zone: dto.session_time_zone,
                    message: dto.message,
                    thread_id: dto.thread_id,
                    subagent: dto.subagent,
                    subagent_title: dto.subagent_title,
                    subagent_parent: dto.subagent_parent,
                    input: dto.input,
                    result: dto.result,
                    delivered: dto.delivered,
                    seq: dto.seq,
                    started: dto.started,
                    started_at: dto.started_at,
                    finished_at: None,
                    status: dto.status,
                    budget_deadline: dto.budget_deadline,
                    reply: dto.reply,
                    usage: dto.usage,
                    usage_seq: dto.usage_seq,
                    error: dto.error,
                    approval: dto.approval,
                    vault_request: dto.vault_request,
                    question: dto.question,
                    cwd: dto.cwd,
                    cwd_writable: dto.cwd_writable,
                    cwd_configured: dto.cwd_configured,
                    once_grant: dto.once_grant,
                    once_read_grant: dto.once_read_grant,
                    computer: dto.computer,
                    access: dto.access.map(|access| AccessView {
                        full_access: access.full_access,
                        grants: access.grants,
                        read_grants: access.read_grants,
                        cwd_writable: access.cwd_writable,
                        computers: access.computers,
                    }),
                    steps: Vec::new(),
                    actions: Vec::new(),
                    plan: dto.plan,
                    tainted: dto.tainted,
                    external_taint: dto.external_taint,
                    waiting: dto.waiting,
                };
                if !view.quiet && view.subagent.is_none() {
                    state.chat_runs.entry(view.chat).or_default().follow(
                        view.id,
                        view.seq,
                        view.status,
                    );
                }
                state.runs.insert(run_id, view);
            }
            EntityPayload::RunReply(dto) => {
                child_runs.push((row, dto.run));
                run_replies
                    .entry(dto.run)
                    .or_default()
                    .push((dto.ordinal, dto.reply));
            }
            EntityPayload::RunSteer(dto) => {
                child_runs.push((row, dto.run));
                if let Some(seq) = dto.message_seq
                    && !dto.app_context.is_empty()
                {
                    state
                        .run_steer_contexts
                        .insert((dto.run, dto.message), (seq, dto.app_context));
                }
                run_steers
                    .entry(dto.run)
                    .or_default()
                    .push((dto.ordinal, dto.message));
            }
            EntityPayload::RunAnswer(dto) => {
                child_runs.push((row, dto.run));
                let key = (dto.run, dto.step, dto.call);
                match dto.kind {
                    RunAnswerKind::Vault => {
                        let answer: String =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(&row.kind, &row.entity_id, error.to_string())
                            })?;
                        state.vault_answers.insert(key, answer);
                    }
                    RunAnswerKind::Memory => {
                        let answer: String =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(&row.kind, &row.entity_id, error.to_string())
                            })?;
                        state.memory_answers.insert(key, answer);
                    }
                    RunAnswerKind::Plan => {
                        let plan: Vec<PlanEntry> =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(&row.kind, &row.entity_id, error.to_string())
                            })?;
                        state.plan_writes.insert(key, plan);
                    }
                    RunAnswerKind::Subagent => {
                        let answer: String =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(&row.kind, &row.entity_id, error.to_string())
                            })?;
                        state.subagent_answers.insert(key, answer);
                    }
                }
            }
            EntityPayload::ReplySeq(dto) => {
                child_runs.push((row, dto.run));
                state.insert_reply_seq((dto.run, dto.step), dto.seq);
            }
            EntityPayload::WaitSkip(dto) => {
                child_runs.push((row, dto.run));
                wait_skips
                    .entry(dto.run)
                    .or_default()
                    .push((dto.ordinal, dto.skipped));
            }
            EntityPayload::Question(dto) => {
                let answer_context = dto
                    .answer_app_context_seq
                    .map(|seq| (seq, dto.answer_app_context.clone()));
                let view = QuestionView::from(dto);
                if let (Some(answer_id), Some((seq, entries))) = (view.answer, answer_context)
                    && !entries.is_empty()
                {
                    state
                        .run_steer_contexts
                        .insert((view.run, answer_id), (seq, entries));
                }
                state.questions.insert(view.question, view);
            }
            EntityPayload::VaultRequest(_) => {}
            EntityPayload::NotificationMute(dto) => {
                state
                    .notification_mutes
                    .insert((dto.user, dto.scope), dto.muted);
            }
            EntityPayload::InFlightMode(dto) => {
                state.in_flight_modes.insert(dto.user, dto.mode);
            }
            EntityPayload::UserApprovalMode(dto) => {
                state.approval_modes.insert(dto.user, dto.mode);
            }
            EntityPayload::PrimaryBot(dto) => {
                state.primary_bots.insert(dto.user, dto.bot);
            }
            EntityPayload::PrimaryBotInitialized(dto) => {
                state.primary_bot_initialized.insert(dto.user);
            }
            EntityPayload::VaultUse(_) => {}
            EntityPayload::VaultLastUse(dto) => {
                state.insert_vault_last_use(dto.entry, (dto.at, dto.bot));
            }
            EntityPayload::FirstUse(dto) => {
                state
                    .first_use_allowed
                    .insert((dto.bot, dto.user, dto.computer));
            }
            EntityPayload::ComputerGrant(_) => {}
            EntityPayload::ScriptRun(dto) => {
                state
                    .script_runs
                    .insert((dto.bot, dto.user, dto.skill, dto.script));
            }
            EntityPayload::McpCall(_) | EntityPayload::StandingAdmission(_) => {}
            EntityPayload::ScreenRun(dto) => {
                state.screen_runs.insert(dto.run);
            }
            EntityPayload::AppControlRun(dto) => {
                state.app_control_runs.insert((dto.run, dto.computer));
            }
            EntityPayload::OwnerComputer(dto) => {
                state
                    .owner_computer_allowed
                    .insert((dto.owner, dto.computer));
            }
            EntityPayload::LocalRun(dto) => {
                child_runs.push((row, dto.run));
                state.local_runs.insert(dto.run);
            }
            EntityPayload::RunDeniedCalls(dto) => {
                child_runs.push((row, dto.run));
                state.run_denied_calls.insert(dto.run, dto.calls);
            }
            EntityPayload::ScreenGeneration(dto) => {
                *state.screen_generation_entry_or_default((dto.computer, dto.bot)) = dto.generation;
            }
            EntityPayload::ScreenMove(dto) => {
                state.insert_screen_moved_from(dto.bot, dto.from_computer);
            }
            EntityPayload::StandingWork(_) => {}
        }
    }

    // `vault_run_grants` is hydrated directly from `hot_projections.vault_run_grants`
    // in `hydrate_hot_projections` below so `State::vault_requests` stays empty.

    if settings_count != 1 {
        return Err(format!(
            "required space_settings(singleton) row count is {settings_count}, expected 1"
        ));
    }
    for (row, run) in child_runs {
        if !active_runs.contains(&run) {
            return Err(invalid(
                &row.kind,
                &row.entity_id,
                format!("parent active_run {run} is missing"),
            ));
        }
    }

    rules.sort_by_key(|(ordinal, _)| *ordinal);
    state.rules = rules.into_iter().map(|(_, v)| v).collect();

    skills.sort_by_key(|(ordinal, _)| *ordinal);
    state.skills = skills.into_iter().map(|(_, v)| v).collect();

    mcps.sort_by_key(|(ordinal, _)| *ordinal);
    state.mcps = mcps.into_iter().map(|(_, v)| v).collect();

    plugins.sort_by_key(|(ordinal, _)| *ordinal);
    state.plugins = plugins.into_iter().map(|(_, v)| v).collect();

    vault.sort_by_key(|(ordinal, _)| *ordinal);
    state.vault = vault.into_iter().map(|(_, v)| v).collect();

    for (run_id, mut replies) in run_replies {
        replies.sort_by_key(|(ordinal, _)| *ordinal);
        state
            .replies
            .insert(run_id, replies.into_iter().map(|(_, r)| r).collect());
    }
    for (run_id, mut steers) in run_steers {
        steers.sort_by_key(|(ordinal, _)| *ordinal);
        state
            .run_steers
            .insert(run_id, steers.into_iter().map(|(_, m)| m).collect());
    }
    for (run_id, mut skips) in wait_skips {
        skips.sort_by_key(|(ordinal, _)| *ordinal);
        state
            .wait_skips
            .insert(run_id, skips.into_iter().map(|(_, s)| s).collect());
    }

    hydrate_hot_projections(&mut state, &active_runs, hot_projections, max_updated_seq)?;

    // A Bot recorded before folder tombstones existed still occupies its
    // folder. Keep that name so deleting it later never frees a directory its
    // files may remain in.
    for bot in state.bots.values() {
        state
            .used_bot_workspace_dirs
            .insert(bot.effective_workspace_dir().to_ascii_lowercase());
    }
    state.roster_seq = roster_watermark;
    Ok(state)
}

fn hydrate_hot_projections(
    state: &mut State,
    active_runs: &BTreeSet<Id>,
    hot_projections: &HotProjectionRows,
    max_updated_seq: Option<Seq>,
) -> Result<(), String> {
    let invalid = |table: &str, id: &str, reason: String| {
        format!("required projection {table} {id} is unreadable: {reason}")
    };
    let parse_id = |table: &str, row_id: &str, field: &str, text: &str| {
        text.parse::<Id>()
            .map_err(|error| invalid(table, row_id, format!("{field} is not a valid id: {error}")))
    };
    let check_seq = |table: &str, row_id: &str, field: &str, raw: i64| -> Result<Seq, String> {
        let seq = Seq::from_i64(raw)
            .ok_or_else(|| invalid(table, row_id, format!("{field} is not a valid cursor")))?;
        if let Some(last_seq) = max_updated_seq
            && seq > last_seq
        {
            return Err(invalid(
                table,
                row_id,
                format!("{field} is ahead of projection_seq"),
            ));
        }
        Ok(seq)
    };

    // 1. Active Run steps (from proj_runs) and actions + screenshot generations
    //    (authoritatively from proj_run_actions, with legacy fallback to
    //    proj_runs.actions_json for in-flight N-1 runs across rolling upgrades).
    let mut seen_proj_runs = BTreeSet::new();
    let mut seen_action_ids = HashSet::new();
    let mut actions_by_run: HashMap<Id, Vec<(ActionView, Option<u64>)>> = HashMap::new();
    for action_row in &hot_projections.active_run_actions {
        let _seq = check_seq(
            "proj_run_actions",
            &action_row.action_id,
            "seq",
            action_row.seq,
        )?;
        let run_id = parse_id(
            "proj_run_actions",
            &action_row.action_id,
            "run_id",
            &action_row.run_id,
        )?;
        if !active_runs.contains(&run_id) {
            return Err(invalid(
                "proj_run_actions",
                &action_row.action_id,
                format!("parent active_run {run_id} is missing"),
            ));
        }
        let action_id = parse_id(
            "proj_run_actions",
            &action_row.action_id,
            "action_id",
            &action_row.action_id,
        )?;
        if !seen_action_ids.insert(action_id) {
            return Err(invalid(
                "proj_run_actions",
                &action_row.action_id,
                format!("duplicate action id {action_id}"),
            ));
        }
        let generation = match action_row.screenshot_generation {
            Some(value) => Some(u64::try_from(value).map_err(|_| {
                invalid(
                    "proj_run_actions",
                    &action_row.action_id,
                    format!("negative screenshot_generation {value}"),
                )
            })?),
            None => None,
        };
        let view = action_row.clone().into_view().map_err(|error| {
            invalid("proj_run_actions", &action_row.action_id, error.to_string())
        })?;
        actions_by_run
            .entry(run_id)
            .or_default()
            .push((view, generation));
    }
    for row in &hot_projections.active_runs {
        let _seq = check_seq("proj_runs", &row.run_id, "seq", row.seq)?;
        let run_id = parse_id("proj_runs", &row.run_id, "run_id", &row.run_id)?;
        if !seen_proj_runs.insert(run_id) {
            return Err(invalid(
                "proj_runs",
                &row.run_id,
                "duplicate active run_id".to_owned(),
            ));
        }
        let status: RunStatus =
            serde_json::from_value(serde_json::Value::String(row.status.clone()))
                .map_err(|error| invalid("proj_runs", &row.run_id, format!("status: {error}")))?;
        if !status.is_active() {
            return Err(invalid(
                "proj_runs",
                &row.run_id,
                "non-active run returned by active proj_runs query".to_owned(),
            ));
        }
        let Some(run) = state.runs.get_mut(&run_id) else {
            return Err(invalid(
                "proj_runs",
                &row.run_id,
                format!("parent active_run {run_id} is missing"),
            ));
        };
        if run.status != status {
            return Err(invalid(
                "proj_runs",
                &row.run_id,
                format!(
                    "status {:?} disagrees with active_run entity status {:?}",
                    status, run.status
                ),
            ));
        }
        let step_dtos: Vec<StepDto> = serde_json::from_str(&row.steps_json)
            .map_err(|error| invalid("proj_runs", &row.run_id, format!("steps_json: {error}")))?;
        let mut steps = Vec::with_capacity(step_dtos.len());
        for dto in step_dtos {
            if dto.run != run_id {
                return Err(invalid(
                    "proj_runs",
                    &row.run_id,
                    format!("step run {} disagrees with run_id {run_id}", dto.run),
                ));
            }
            steps.push(StepView::from(dto));
        }
        let mut actions = Vec::new();
        if let Some(proj_actions) = actions_by_run.remove(&run_id) {
            let mut legacy_generations = HashMap::new();
            if row.actions_json != "[]"
                && let Ok(legacy_dtos) = serde_json::from_str::<Vec<ActionDto>>(&row.actions_json)
            {
                for dto in legacy_dtos {
                    if dto.run == run_id
                        && let Some(generation) = dto.screenshot_generation
                    {
                        legacy_generations.insert(dto.id, generation);
                    }
                }
            }
            actions.reserve(proj_actions.len());
            for (action, generation) in proj_actions {
                if let Some(screenshot_gen) =
                    generation.or_else(|| legacy_generations.get(&action.id).copied())
                {
                    state
                        .screenshot_generations
                        .insert(action.id, screenshot_gen);
                }
                actions.push(action);
            }
        } else if row.actions_json != "[]" {
            // Legacy fallback when an older synthetic fixture or N-1 row has
            // populated `actions_json` without `proj_run_actions` rows.
            let action_dtos: Vec<ActionDto> =
                serde_json::from_str(&row.actions_json).map_err(|error| {
                    invalid("proj_runs", &row.run_id, format!("actions_json: {error}"))
                })?;
            actions.reserve(action_dtos.len());
            for dto in action_dtos {
                if dto.run != run_id {
                    return Err(invalid(
                        "proj_runs",
                        &row.run_id,
                        format!("action run {} disagrees with run_id {run_id}", dto.run),
                    ));
                }
                if !seen_action_ids.insert(dto.id) {
                    return Err(invalid(
                        "proj_runs",
                        &row.run_id,
                        format!("duplicate action id {}", dto.id),
                    ));
                }
                if let Some(generation) = dto.screenshot_generation {
                    state.screenshot_generations.insert(dto.id, generation);
                }
                actions.push(ActionView::from(dto));
            }
        }
        run.steps = steps;
        run.actions = actions;
    }
    if seen_proj_runs != *active_runs {
        let missing = active_runs
            .difference(&seen_proj_runs)
            .next()
            .expect("sets differ and seen_proj_runs is a subset of active_runs");
        return Err(invalid(
            "proj_runs",
            &missing.to_string(),
            format!("active_run entity {missing} is missing from active proj_runs"),
        ));
    }

    // 2. Active non-persistent Vault run grants from `vault_requests`.
    for row in &hot_projections.vault_run_grants {
        let run_id = parse_id("vault_requests", &row.run_id, "run_id", &row.run_id)?;
        let entry_id = parse_id(
            "vault_requests",
            &row.entry_id,
            "granted_entry_id",
            &row.entry_id,
        )?;
        if active_runs.contains(&run_id) {
            state.vault_run_grants.insert((run_id, entry_id));
        }
    }

    let parse_scalar = |_table: &str, _row_id: &str, _field: &str, text: &str| {
        serde_json::Value::String(text.to_owned())
    };
    let parse_timestamp = |table: &str, row_id: &str, field: &str, micros: i64| {
        Timestamp::from_microseconds(micros)
            .ok_or_else(|| invalid(table, row_id, format!("{field} is not a valid timestamp")))
    };
    let parse_bool = |table: &str, row_id: &str, field: &str, raw: i64| match raw {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(invalid(
            table,
            row_id,
            format!("{field} has invalid boolean value {other}"),
        )),
    };
    let parse_member = |table: &str,
                        parent_id: &str,
                        kind: &str,
                        id_str: &str,
                        role_str: &str,
                        added_by: Option<&str>,
                        subscription: Option<&str>,
                        ordinal: i64|
     -> Result<(i64, GroupMemberView), String> {
        let member_id = parse_id(table, parent_id, "member_id", id_str)?;
        let member = match kind {
            "user" => GroupMemberRef::User { id: member_id },
            "bot" => GroupMemberRef::Bot { id: member_id },
            other => {
                return Err(invalid(
                    table,
                    parent_id,
                    format!("unknown member kind {other}"),
                ));
            }
        };
        let role: GroupRole =
            serde_json::from_value(parse_scalar(table, parent_id, "role", role_str))
                .map_err(|error| invalid(table, parent_id, format!("role: {error}")))?;
        let added_by = added_by
            .map(|text| parse_id(table, parent_id, "added_by", text))
            .transpose()?;
        let subscription = subscription
            .map(|text| {
                serde_json::from_value(parse_scalar(table, parent_id, "subscription", text))
                    .map_err(|error| invalid(table, parent_id, format!("subscription: {error}")))
            })
            .transpose()?;
        if ordinal < 0 {
            return Err(invalid(
                table,
                parent_id,
                format!("ordinal {ordinal} must be non-negative"),
            ));
        }
        Ok((
            ordinal,
            GroupMemberView {
                member,
                added_by,
                role,
                subscription,
            },
        ))
    };

    // 3. Batch 1 canonical core entities (`bots`, `computers`,
    //    `computer_grants`, `chats`, `groups`, `group_members`, `boards`,
    //    `board_grants`, `standing_works`).
    for row in &hot_projections.bots {
        let id = parse_id("bots", &row.bot_id, "bot_id", &row.bot_id)?;
        let owner = parse_id("bots", &row.bot_id, "owner_id", &row.owner_id)?;
        let computer = parse_id("bots", &row.bot_id, "computer_id", &row.computer_id)?;
        let chat = parse_id("bots", &row.bot_id, "chat_id", &row.chat_id)?;
        let created = parse_timestamp("bots", &row.bot_id, "created", row.created)?;
        let access = serde_json::from_str(&row.access_json)
            .map_err(|error| invalid("bots", &row.bot_id, format!("access_json: {error}")))?;
        let grants = serde_json::from_str(&row.grants_json)
            .map_err(|error| invalid("bots", &row.bot_id, format!("grants_json: {error}")))?;
        let read_grants = serde_json::from_str(&row.read_grants_json)
            .map_err(|error| invalid("bots", &row.bot_id, format!("read_grants_json: {error}")))?;
        let computer_access = serde_json::from_str(&row.computer_access_json).map_err(|error| {
            invalid(
                "bots",
                &row.bot_id,
                format!("computer_access_json: {error}"),
            )
        })?;
        let thinking = row
            .thinking
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar("bots", &row.bot_id, "thinking", text))
                    .map_err(|error| invalid("bots", &row.bot_id, format!("thinking: {error}")))
            })
            .transpose()?;
        let model = row
            .model_id
            .as_deref()
            .map(|text| parse_id("bots", &row.bot_id, "model_id", text))
            .transpose()?;
        let skills = serde_json::from_str(&row.skills_json)
            .map_err(|error| invalid("bots", &row.bot_id, format!("skills_json: {error}")))?;
        let mcps = serde_json::from_str(&row.mcps_json)
            .map_err(|error| invalid("bots", &row.bot_id, format!("mcps_json: {error}")))?;
        let picture = row
            .picture_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text)
                    .map_err(|error| invalid("bots", &row.bot_id, format!("picture_json: {error}")))
            })
            .transpose()?;
        let response_mode = serde_json::from_value(parse_scalar(
            "bots",
            &row.bot_id,
            "response_mode",
            &row.response_mode,
        ))
        .map_err(|error| invalid("bots", &row.bot_id, format!("response_mode: {error}")))?;
        let view = BotView {
            id,
            owner,
            access,
            manage_bots: parse_bool("bots", &row.bot_id, "manage_bots", row.manage_bots)?,
            name: row.name.clone(),
            description: row.description.clone(),
            instructions: row.instructions.clone(),
            workspace_dir: row.workspace_dir.clone(),
            computer,
            chat,
            created,
            full_access: parse_bool("bots", &row.bot_id, "full_access", row.full_access)?,
            grants,
            read_grants,
            computer_access,
            granted_computers: Vec::new(),
            thinking,
            model,
            model_name: row.model_name.clone(),
            skills,
            mcps,
            picture,
            response_mode,
            usage: Default::default(),
        };
        if state.bots.insert(id, view).is_some() {
            return Err(invalid("bots", &row.bot_id, "duplicate bot_id".to_owned()));
        }
    }

    for row in &hot_projections.computers {
        let id = parse_id(
            "computers",
            &row.computer_id,
            "computer_id",
            &row.computer_id,
        )?;
        let owner = parse_id("computers", &row.computer_id, "owner_id", &row.owner_id)?;
        let sharing: ComputerSharing = serde_json::from_value(parse_scalar(
            "computers",
            &row.computer_id,
            "sharing",
            &row.sharing,
        ))
        .map_err(|error| invalid("computers", &row.computer_id, format!("sharing: {error}")))?;
        let ssh = row
            .ssh_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("computers", &row.computer_id, format!("ssh_json: {error}"))
                })
            })
            .transpose()?;
        let execution_policy = row
            .execution_policy
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar(
                    "computers",
                    &row.computer_id,
                    "execution_policy",
                    text,
                ))
                .map_err(|error| {
                    invalid(
                        "computers",
                        &row.computer_id,
                        format!("execution_policy: {error}"),
                    )
                })
            })
            .transpose()?;
        let screen_geometry = row
            .screen_geometry
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar(
                    "computers",
                    &row.computer_id,
                    "screen_geometry",
                    text,
                ))
                .map_err(|error| {
                    invalid(
                        "computers",
                        &row.computer_id,
                        format!("screen_geometry: {error}"),
                    )
                })
            })
            .transpose()?;
        let view = recorded_computer(
            id,
            owner,
            row.kind.clone(),
            row.workspace.clone().unwrap_or_default(),
            row.name.clone(),
            sharing,
            parse_bool("computers", &row.computer_id, "is_space", row.is_space)?,
            ssh,
            execution_policy,
            screen_geometry,
        )
        .map_err(|reason| invalid("computers", &row.computer_id, reason.to_owned()))?;
        if state.computers.insert(id, view).is_some() {
            return Err(invalid(
                "computers",
                &row.computer_id,
                "duplicate computer_id".to_owned(),
            ));
        }
    }

    for row in &hot_projections.computer_grants {
        let computer = parse_id(
            "computer_grants",
            &row.computer_id,
            "computer_id",
            &row.computer_id,
        )?;
        let bot = parse_id("computer_grants", &row.bot_id, "bot_id", &row.bot_id)?;
        if !state.computer_grants.insert((computer, bot)) {
            return Err(invalid(
                "computer_grants",
                &format!("{computer}:{bot}"),
                "duplicate computer grant".to_owned(),
            ));
        }
    }

    for row in &hot_projections.chats {
        let id = parse_id("chats", &row.chat_id, "chat_id", &row.chat_id)?;
        let owner = parse_id("chats", &row.chat_id, "owner_id", &row.owner_id)?;
        let bot = parse_id("chats", &row.chat_id, "bot_id", &row.bot_id)?;
        let status: ChatStatus =
            serde_json::from_value(parse_scalar("chats", &row.chat_id, "status", &row.status))
                .map_err(|error| invalid("chats", &row.chat_id, format!("status: {error}")))?;
        let active_run = row
            .active_run_id
            .as_deref()
            .map(|text| parse_id("chats", &row.chat_id, "active_run_id", text))
            .transpose()?;
        let plan = row
            .plan_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text)
                    .map_err(|error| invalid("chats", &row.chat_id, format!("plan_json: {error}")))
            })
            .transpose()?;
        let waiting = row
            .waiting_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("chats", &row.chat_id, format!("waiting_json: {error}"))
                })
            })
            .transpose()?;
        let failed = parse_bool("chats", &row.chat_id, "failed", row.failed)?;
        let view = ChatView {
            id,
            owner,
            bot,
            status,
            active_run,
            plan,
            waiting,
            background: None,
            last_message_preview: None,
        };
        if state.chats.insert(id, view).is_some() {
            return Err(invalid(
                "chats",
                &row.chat_id,
                "duplicate chat_id".to_owned(),
            ));
        }
        if failed {
            state.chat_runs.entry(id).or_default().failed = true;
        }
    }

    let mut group_members: HashMap<Id, Vec<(i64, GroupMemberView)>> = HashMap::new();
    let mut seen_group_members: HashSet<(Id, String, Id)> = HashSet::new();
    for row in &hot_projections.group_members {
        let group_id = parse_id("group_members", &row.group_id, "group_id", &row.group_id)?;
        let (ordinal, member) = parse_member(
            "group_members",
            &row.group_id,
            &row.member_kind,
            &row.member_id,
            &row.role,
            row.added_by.as_deref(),
            row.subscription.as_deref(),
            row.ordinal,
        )?;
        if !seen_group_members.insert((group_id, row.member_kind.clone(), member.member.id())) {
            return Err(invalid(
                "group_members",
                &row.group_id,
                format!("duplicate group member {:?}", member.member),
            ));
        }
        group_members
            .entry(group_id)
            .or_default()
            .push((ordinal, member));
    }

    for row in &hot_projections.groups {
        let id = parse_id("groups", &row.group_id, "group_id", &row.group_id)?;
        let owner = parse_id("groups", &row.group_id, "owner_id", &row.owner_id)?;
        let created = parse_timestamp("groups", &row.group_id, "created", row.created)?;
        let everyone = row
            .everyone_role
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar("groups", &row.group_id, "everyone_role", text))
                    .map_err(|error| {
                        invalid("groups", &row.group_id, format!("everyone_role: {error}"))
                    })
            })
            .transpose()?;
        let status: ChatStatus =
            serde_json::from_value(parse_scalar("groups", &row.group_id, "status", &row.status))
                .map_err(|error| invalid("groups", &row.group_id, format!("status: {error}")))?;
        let active_runs = serde_json::from_str(&row.active_runs_json).map_err(|error| {
            invalid(
                "groups",
                &row.group_id,
                format!("active_runs_json: {error}"),
            )
        })?;
        let deleted_bots = serde_json::from_str(&row.deleted_bots_json).map_err(|error| {
            invalid(
                "groups",
                &row.group_id,
                format!("deleted_bots_json: {error}"),
            )
        })?;
        let board_id = row
            .board_id
            .as_deref()
            .map(|text| parse_id("groups", &row.group_id, "board_id", text))
            .transpose()?;
        let canvas = row
            .canvas_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("groups", &row.group_id, format!("canvas_json: {error}"))
                })
            })
            .transpose()?;
        let failed = parse_bool("groups", &row.group_id, "failed", row.failed)?;
        let mut members = group_members.remove(&id).unwrap_or_default();
        members.sort_by_key(|(ordinal, _)| *ordinal);
        let view = GroupView {
            id,
            owner,
            name: row.name.clone(),
            description: row.description.clone(),
            created,
            members: members.into_iter().map(|(_, m)| m).collect(),
            everyone,
            status,
            active_runs,
            deleted_bots,
            background: None,
            board_id,
            canvas_present: None,
            canvas,
            last_message_preview: None,
        };
        if state.groups.insert(id, view).is_some() {
            return Err(invalid(
                "groups",
                &row.group_id,
                "duplicate group_id".to_owned(),
            ));
        }
        if failed {
            state.chat_runs.entry(id).or_default().failed = true;
        }
    }
    if let Some((orphan_group, _)) = group_members.into_iter().next() {
        return Err(invalid(
            "group_members",
            &orphan_group.to_string(),
            format!("parent group {orphan_group} is missing"),
        ));
    }

    let mut board_grants: HashMap<Id, Vec<(i64, GroupMemberView)>> = HashMap::new();
    let mut seen_board_grants: HashSet<(Id, String, Id)> = HashSet::new();
    for row in &hot_projections.board_grants {
        let board_id = parse_id("board_grants", &row.board_id, "board_id", &row.board_id)?;
        let (ordinal, grant) = parse_member(
            "board_grants",
            &row.board_id,
            &row.principal_kind,
            &row.principal_id,
            &row.role,
            row.added_by.as_deref(),
            row.subscription.as_deref(),
            row.ordinal,
        )?;
        if !seen_board_grants.insert((board_id, row.principal_kind.clone(), grant.member.id())) {
            return Err(invalid(
                "board_grants",
                &row.board_id,
                format!("duplicate board grant {:?}", grant.member),
            ));
        }
        board_grants
            .entry(board_id)
            .or_default()
            .push((ordinal, grant));
    }

    for row in &hot_projections.boards {
        let board = parse_id("boards", &row.board_id, "board_id", &row.board_id)?;
        let owner = parse_id("boards", &row.board_id, "owner_id", &row.owner_id)?;
        let claimants = serde_json::from_str(&row.claimants_json).map_err(|error| {
            invalid("boards", &row.board_id, format!("claimants_json: {error}"))
        })?;
        let tags = serde_json::from_str(&row.tags_json)
            .map_err(|error| invalid("boards", &row.board_id, format!("tags_json: {error}")))?;
        let created = parse_timestamp("boards", &row.board_id, "created", row.created)?;
        let standalone = parse_bool("boards", &row.board_id, "standalone", row.standalone)?;
        let everyone = row
            .everyone_role
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar("boards", &row.board_id, "everyone_role", text))
                    .map_err(|error| {
                        invalid("boards", &row.board_id, format!("everyone_role: {error}"))
                    })
            })
            .transpose()?;
        let archived = parse_bool("boards", &row.board_id, "archived", row.archived)?;
        let canvas = row
            .canvas_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("boards", &row.board_id, format!("canvas_json: {error}"))
                })
            })
            .transpose()?;
        let deleted_bots = serde_json::from_str(&row.deleted_bots_json).map_err(|error| {
            invalid(
                "boards",
                &row.board_id,
                format!("deleted_bots_json: {error}"),
            )
        })?;
        let failed = parse_bool("boards", &row.board_id, "failed", row.failed)?;
        let mut grants = board_grants.remove(&board).unwrap_or_default();
        grants.sort_by_key(|(ordinal, _)| *ordinal);
        let view = BoardView {
            board,
            owner,
            name: row.name.clone(),
            description: row.description.clone(),
            claimants,
            tags,
            created,
            standalone,
            members: grants.into_iter().map(|(_, g)| g).collect(),
            everyone,
            archived,
            canvas_present: None,
            canvas,
            deleted_bots,
        };
        if state.boards.insert(board, view).is_some() {
            return Err(invalid(
                "boards",
                &row.board_id,
                "duplicate board_id".to_owned(),
            ));
        }
        if failed {
            state.chat_runs.entry(board).or_default().failed = true;
        }
    }
    if let Some((orphan_board, _)) = board_grants.into_iter().next() {
        return Err(invalid(
            "board_grants",
            &orphan_board.to_string(),
            format!("parent board {orphan_board} is missing"),
        ));
    }

    for row in &hot_projections.standing_works {
        let work = parse_id("standing_works", &row.work_id, "work_id", &row.work_id)?;
        let bot = parse_id("standing_works", &row.work_id, "bot_id", &row.bot_id)?;
        let conversation = parse_id(
            "standing_works",
            &row.work_id,
            "conversation_id",
            &row.conversation_id,
        )?;
        let creator = parse_id(
            "standing_works",
            &row.work_id,
            "creator_id",
            &row.creator_id,
        )?;
        let trigger = serde_json::from_str(&row.trigger_json).map_err(|error| {
            invalid(
                "standing_works",
                &row.work_id,
                format!("trigger_json: {error}"),
            )
        })?;
        let prompt_author = row
            .prompt_author_id
            .as_deref()
            .map(|text| parse_id("standing_works", &row.work_id, "prompt_author_id", text))
            .transpose()?;
        let next_due = row
            .next_due
            .map(|micros| parse_timestamp("standing_works", &row.work_id, "next_due", micros))
            .transpose()?;
        let failures = u32::try_from(row.failures).map_err(|_| {
            invalid(
                "standing_works",
                &row.work_id,
                format!("failures {} is out of range", row.failures),
            )
        })?;
        let seq = check_seq("standing_works", &row.work_id, "seq", row.seq)?;
        let trigger_generation = u64::try_from(row.trigger_generation).map_err(|_| {
            invalid(
                "standing_works",
                &row.work_id,
                format!(
                    "trigger_generation {} is out of range",
                    row.trigger_generation
                ),
            )
        })?;
        let last_failed_run = row
            .last_failed_run_id
            .as_deref()
            .map(|text| parse_id("standing_works", &row.work_id, "last_failed_run_id", text))
            .transpose()?;
        let view = StandingWorkView {
            work,
            bot,
            conversation,
            creator,
            name: row.name.clone(),
            trigger,
            prompt: row.prompt.clone(),
            prompt_author,
            time_zone: row.time_zone.clone(),
            paused: parse_bool("standing_works", &row.work_id, "paused", row.paused)?,
            done: parse_bool("standing_works", &row.work_id, "done", row.done)?,
            next_due,
            failures,
            seq,
            trigger_generation,
            last_failed_run,
            fingerprint: row.fingerprint.clone(),
            can_manage: None,
        };
        if state.standing_work.insert(work, view).is_some() {
            return Err(invalid(
                "standing_works",
                &row.work_id,
                "duplicate work_id".to_owned(),
            ));
        }
    }

    Ok(())
}

/// Fails closed unless entities-hydrated Hot control & active-run state matches
/// the full event-replayed `State` on every Hot field.
#[cfg(any(test, feature = "test-support"))]
pub fn verify_hot_state_parity(hydrated: &State, replayed: &State) -> Result<(), String> {
    macro_rules! check_eq {
        ($label:expr, $left:expr, $right:expr) => {
            if $left != $right {
                return Err(format!(
                    "entities-hydrated Hot State disagrees with replayed State on {}",
                    $label
                ));
            }
        };
    }

    check_eq!("users", hydrated.users, replayed.users);
    check_eq!("user_order", hydrated.user_order, replayed.user_order);
    if hydrated.roster_seq < replayed.roster_seq {
        return Err(format!(
            "entities-hydrated Hot State disagrees with replayed State on roster_seq: {:?} < {:?}",
            hydrated.roster_seq, replayed.roster_seq
        ));
    }
    check_eq!("providers", hydrated.providers, replayed.providers);
    check_eq!("models", hydrated.models, replayed.models);
    check_eq!(
        "default_thinking",
        hydrated.default_thinking,
        replayed.default_thinking
    );
    check_eq!("review_model", hydrated.review_model, replayed.review_model);
    check_eq!(
        "welcome_bot_setting",
        hydrated.welcome_bot_setting,
        replayed.welcome_bot_setting
    );
    check_eq!(
        "standing_work_paused",
        hydrated.standing_work_paused,
        replayed.standing_work_paused
    );
    check_eq!(
        "allow_personal_providers_setting",
        hydrated.allow_personal_providers_setting,
        replayed.allow_personal_providers_setting
    );
    check_eq!(
        "desktop_quotas",
        hydrated.desktop_quotas,
        replayed.desktop_quotas
    );
    check_eq!("bots", hydrated.bots, replayed.bots);
    check_eq!(
        "computer_order",
        hydrated.computer_order,
        replayed.computer_order
    );
    // Hosted Computers omit their runtime-overlaid workspace from ComputerDto.
    // An SSH Computer's default remote directory is recorded state, so it does
    // survive the round trip.
    let normalize_computers = |computers: &HashMap<Id, ComputerView>| {
        computers
            .iter()
            .map(|(id, view)| {
                let mut view = view.clone();
                if view.kind == "hosted" {
                    view.workspace.clear();
                }
                (*id, view)
            })
            .collect::<HashMap<_, _>>()
    };
    check_eq!(
        "computers",
        normalize_computers(&hydrated.computers),
        normalize_computers(&replayed.computers)
    );
    check_eq!("chats", hydrated.chats, replayed.chats);
    check_eq!("groups", hydrated.groups, replayed.groups);
    check_eq!("group_order", hydrated.group_order, replayed.group_order);
    if !hydrated.tasks.is_empty() {
        return Err("entities-hydrated Hot State must not retain tasks".to_owned());
    }
    check_eq!("boards", hydrated.boards, replayed.boards);
    check_eq!(
        "notification_mutes",
        hydrated.notification_mutes,
        replayed.notification_mutes
    );
    check_eq!(
        "in_flight_modes",
        hydrated.in_flight_modes,
        replayed.in_flight_modes
    );
    check_eq!(
        "approval_modes",
        hydrated.approval_modes,
        replayed.approval_modes
    );
    check_eq!("primary_bots", hydrated.primary_bots, replayed.primary_bots);
    check_eq!(
        "primary_bot_initialized",
        hydrated.primary_bot_initialized,
        replayed.primary_bot_initialized
    );
    if !hydrated.page_acls.is_empty() {
        return Err("entities-hydrated Hot State must not retain page_acls".to_owned());
    }

    // Non-empty / failed ChatRuns entries must match across live Chats, Groups,
    // and standalone Boards.
    let active_chat_runs = |state: &State| {
        state
            .chat_runs
            .iter()
            .filter(|(id, runs)| {
                (state.chats.contains_key(id)
                    || state.groups.contains_key(id)
                    || state.boards.get(id).is_some_and(|board| board.standalone))
                    && (runs.failed || !runs.waiting.is_empty() || !runs.working.is_empty())
            })
            .map(|(id, runs)| (*id, runs.clone()))
            .collect::<HashMap<_, _>>()
    };
    check_eq!(
        "chat_runs",
        active_chat_runs(hydrated),
        active_chat_runs(replayed)
    );

    // Active Runs and their usage ledgers.
    let active_runs: HashMap<Id, RunView> = replayed
        .runs
        .iter()
        .filter(|(_, run)| run.status.is_active())
        .map(|(id, run)| (*id, run.clone()))
        .collect();
    check_eq!("active_runs", hydrated.runs, active_runs);
    hydrated.verify_private_hot_parity(replayed, &active_runs)?;
    check_eq!(
        "attended_runs",
        hydrated.attended_runs,
        replayed.attended_runs
    );
    check_eq!(
        "handed_off_runs",
        hydrated.handed_off_runs,
        replayed.handed_off_runs
    );
    check_eq!(
        "addressed_by_steer_runs",
        hydrated.addressed_by_steer_runs,
        replayed.addressed_by_steer_runs
    );
    check_eq!(
        "run_app_contexts",
        hydrated.run_app_contexts,
        replayed.run_app_contexts
    );
    check_eq!(
        "run_activity",
        hydrated.run_activity,
        replayed
            .run_activity
            .iter()
            .filter(|(run, _)| active_runs.contains_key(run))
            .map(|(k, v)| (*k, *v))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "run_steer_contexts",
        hydrated.run_steer_contexts,
        replayed
            .run_steer_contexts
            .iter()
            .filter(|((run, _), _)| active_runs.contains_key(run))
            .map(|(k, v)| (*k, v.clone()))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "run_steers",
        hydrated.run_steers,
        replayed
            .run_steers
            .iter()
            .filter(|(run, _)| active_runs.contains_key(run))
            .map(|(k, v)| (*k, v.clone()))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "subagent_answers",
        hydrated.subagent_answers,
        replayed
            .subagent_answers
            .iter()
            .filter(|((run, _, _), _)| active_runs.contains_key(run))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<HashMap<_, _>>()
    );

    if !hydrated.approvals.is_empty() {
        return Err("entities-hydrated Hot State must not retain approvals".to_owned());
    }

    let retained_questions: HashMap<Id, QuestionView> = replayed
        .questions
        .iter()
        .filter(|(_, q)| q.pending() || active_runs.contains_key(&q.run))
        .map(|(id, q)| (*id, q.clone()))
        .collect();
    check_eq!("questions", hydrated.questions, retained_questions);
    if !hydrated.vault_requests.is_empty() {
        return Err("entities-hydrated Hot State must not retain vault_requests".to_owned());
    }

    check_eq!("rules", hydrated.rules, replayed.rules);
    check_eq!("skills", hydrated.skills, replayed.skills);
    check_eq!("mcps", hydrated.mcps, replayed.mcps);
    check_eq!("plugins", hydrated.plugins, replayed.plugins);
    if !hydrated.memories.is_empty() {
        return Err("entities-hydrated Hot State must not retain memories".to_owned());
    }
    check_eq!("vault", hydrated.vault, replayed.vault);
    check_eq!(
        "standing_work",
        hydrated.standing_work,
        replayed.standing_work
    );
    check_eq!(
        "vault_answers",
        hydrated.vault_answers,
        replayed
            .vault_answers
            .iter()
            .filter(|((run, _, _), _)| active_runs.contains_key(run))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "memory_answers",
        hydrated.memory_answers,
        replayed
            .memory_answers
            .iter()
            .filter(|((run, _, _), _)| active_runs.contains_key(run))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "plan_writes",
        hydrated.plan_writes,
        replayed
            .plan_writes
            .iter()
            .filter(|((run, _, _), _)| active_runs.contains_key(run))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "first_use_allowed",
        hydrated.first_use_allowed,
        replayed.first_use_allowed
    );
    check_eq!(
        "computer_grants",
        hydrated.computer_grants,
        replayed.computer_grants
    );
    check_eq!("script_runs", hydrated.script_runs, replayed.script_runs);
    check_eq!("screen_runs", hydrated.screen_runs, replayed.screen_runs);
    check_eq!(
        "app_control_runs",
        hydrated.app_control_runs,
        replayed.app_control_runs
    );
    check_eq!(
        "owner_computer_allowed",
        hydrated.owner_computer_allowed,
        replayed.owner_computer_allowed
    );
    check_eq!(
        "local_runs",
        hydrated.local_runs,
        replayed
            .local_runs
            .iter()
            .copied()
            .filter(|run| active_runs.contains_key(run))
            .collect::<std::collections::HashSet<_>>()
    );
    check_eq!(
        "run_denied_calls",
        hydrated.run_denied_calls,
        replayed
            .run_denied_calls
            .iter()
            .filter(|(run, _)| active_runs.contains_key(run))
            .map(|(run, calls)| (*run, calls.clone()))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "replies",
        hydrated.replies,
        replayed
            .replies
            .iter()
            .filter(|(run, _)| active_runs.contains_key(run))
            .map(|(k, v)| (*k, v.clone()))
            .collect::<HashMap<_, _>>()
    );
    let active_resume_notes: HashMap<Id, String> = replayed
        .resume_notes
        .iter()
        .filter(|(id, _)| active_runs.contains_key(id))
        .map(|(id, note)| (*id, note.clone()))
        .collect();
    check_eq!("resume_notes", hydrated.resume_notes, active_resume_notes);
    check_eq!(
        "handoff_runs",
        hydrated.handoff_runs,
        replayed
            .handoff_runs
            .iter()
            .copied()
            .filter(|run| active_runs.contains_key(run))
            .collect::<std::collections::HashSet<_>>()
    );
    check_eq!(
        "handoff_since",
        hydrated.handoff_since,
        replayed
            .handoff_since
            .iter()
            .filter(|(run, _)| active_runs.contains_key(run))
            .map(|(k, v)| (*k, *v))
            .collect::<HashMap<_, _>>()
    );
    check_eq!(
        "handoff_observed",
        hydrated.handoff_observed,
        replayed
            .handoff_observed
            .iter()
            .copied()
            .filter(|run| active_runs.contains_key(run))
            .collect::<std::collections::HashSet<_>>()
    );
    check_eq!(
        "wait_skips",
        hydrated.wait_skips,
        replayed
            .wait_skips
            .iter()
            .filter(|(run, _)| active_runs.contains_key(run))
            .map(|(k, v)| (*k, v.clone()))
            .collect::<HashMap<_, _>>()
    );
    let active_action_ids: std::collections::HashSet<Id> = active_runs
        .values()
        .flat_map(|run| run.actions.iter().map(|action| action.id))
        .collect();
    check_eq!(
        "screenshot_generations",
        hydrated.screenshot_generations,
        replayed
            .screenshot_generations
            .iter()
            .filter(|(action, _)| active_action_ids.contains(action))
            .map(|(k, v)| (*k, *v))
            .collect::<HashMap<_, _>>()
    );
    Ok(())
}
