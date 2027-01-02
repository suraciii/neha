//! Hydrates the bounded Hot directory cache ([`State`]) from authoritative
//! canonical SQL rows.
//!
//! This reconstructs every Hot control-plane and active-run collection without
//! reading event history or CBOR snapshots. Historical and large collections
//! (`messages`, `files`, `pages`, `page_acls`, `tasks`, `approvals`,
//! `memories`, `vault_requests`, `vault_uses`, `group_threads`, `compactions`,
//! `automation_firings`, and terminal `runs`) stay empty and are served directly
//! from SQL.

use std::collections::{BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    BUILTIN_PAYMENTS_EXCEPTION_ID, ComputerSharing, GroupMemberRef, GroupRole, McpScope, PlanEntry,
    RuleEffect, RunStatus, SkillLibrary, SshComputerConfig,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::VaultBots;

use crate::projection::{ActiveRunEntryRow, HotProjectionRows};
use crate::state::{
    AccessView, ActionView, ApprovalExceptionView, AutomationView, BoardView, BotView, ChatStatus,
    ChatView, ComputerView, GroupMemberView, GroupView, LabsOverrideRecord, McpServerView,
    ModelView, PluginView, ProviderView, QuestionView, RuleView, RunUsage, RunView, SkillView,
    State, StateCollections as _, StepView, UserView, VaultView, WorkPlanSummary,
    realtime_dialog_of, recorded_protocol, speech_role_of_recorded,
};

use super::dto::{
    ActiveRunDto, ReplySeqDto, RunAnswerDto, RunAnswerKind, RunReplyDto, RunSteerDto, StepDto,
    WaitSkipDto,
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
        working_dir: workspace,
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
        queued: None,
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
        // Application grants and the foreground policy come from their own
        // columns; a record without them allows no application and asks
        // before bringing one to the foreground.
        app_grants: Vec::new(),
        require_foreground_consent: None,
        // A new Computer starts asking before every update; only a stored
        // policy or a recorded update sets one below.
        update_policy: None,
        path_style: Default::default(),
        // A Hosted Computer always runs in the Space's own sandbox. An SSH
        // Computer runs actions as the remote user, with no fence at all.
        sandboxed,
        home_bots: Vec::new(),
        granted_bots: Vec::new(),
        ssh,
        ssh_status: None,
        // Update facts are process-local channel observations, never recorded.
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        // Update progress is a process-local observation, never recorded.
        update_progress: None,
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    })
}

/// Reconstructs Hot [`State`] from a trusted Space's authoritative canonical
/// SQL rows.
///
/// Fails closed if any row violates identity/security invariants, is missing
/// singleton `space_settings`, stores a terminal `active_run`, carries an
/// orphaned Run child row, or has corrupt/mismatched Hot rows.
#[cfg(any(test, feature = "test-support"))]
pub fn hydrate_hot_state(hot_projections: &HotProjectionRows) -> Result<State, String> {
    hydrate_hot_state_checked(hot_projections, None)
}

/// Validates and reconstructs Hot [`State`] from authoritative canonical SQL
/// rows in a single pass.
///
/// When `max_updated_seq` is supplied (the authoritative `last_seq`), any row
/// whose cursor exceeds it fails validation so the caller refuses the Space
/// instead of trusting ahead-of-cursor rows.
pub fn hydrate_hot_state_checked(
    hot_projections: &HotProjectionRows,
    max_updated_seq: Option<Seq>,
) -> Result<State, String> {
    let mut state = State::default();
    hydrate_hot_projections(&mut state, hot_projections, max_updated_seq)?;
    Ok(state)
}

fn hydrate_hot_projections(
    state: &mut State,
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
                format!("{field} is ahead of last_seq"),
            ));
        }
        Ok(seq)
    };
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
    let parse_u32 = |table: &str, row_id: &str, field: &str, raw: i64| {
        u32::try_from(raw)
            .map_err(|_| invalid(table, row_id, format!("{field} {raw} is out of range")))
    };

    // 0. Active Runs (`active_runs` + `active_run_entries`), needed before
    //    `runs`, `run_actions`, `vault_requests`, and `questions`.
    let mut active_runs = BTreeSet::new();
    for row in &hot_projections.active_run_records {
        let run_id = parse_id("active_runs", &row.run_id, "run_id", &row.run_id)?;
        let chat_id = parse_id("active_runs", &row.run_id, "chat_id", &row.chat_id)?;
        let bot_id = parse_id("active_runs", &row.run_id, "bot_id", &row.bot_id)?;
        let status: RunStatus = serde_json::from_value(parse_scalar(
            "active_runs",
            &row.run_id,
            "status",
            &row.status,
        ))
        .map_err(|error| invalid("active_runs", &row.run_id, format!("status: {error}")))?;
        let dto: ActiveRunDto = serde_json::from_str(&row.state_json)
            .map_err(|error| invalid("active_runs", &row.run_id, format!("state_json: {error}")))?;
        if !dto.status.is_active() || !status.is_active() {
            return Err(invalid(
                "active_runs",
                &row.run_id,
                "a terminal run is stored as active".to_owned(),
            ));
        }
        if dto.id != run_id || dto.chat != chat_id || dto.bot != bot_id || dto.status != status {
            return Err(invalid(
                "active_runs",
                &row.run_id,
                "active_runs metadata columns disagree with state_json".to_owned(),
            ));
        }
        if !active_runs.insert(run_id) {
            return Err(invalid(
                "active_runs",
                &row.run_id,
                "duplicate run_id".to_owned(),
            ));
        }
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
        if dto.usage_total.is_some() || !dto.usage_replies.is_empty() || !dto.usage_steps.is_empty()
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
            origin_attended: dto.origin_attended,
            origin_automation: dto.origin_automation,
            automation: dto.automation,
            quiet: dto.quiet,
            automation_command: dto.automation_command,
            automation_interval: dto.automation_interval,
            automation_generation: dto.automation_generation,
            automation_scheduled_at: dto.automation_scheduled_at,
            automation_manual: dto.automation_manual,
            automation_instruction: dto.automation_instruction,
            session_time_zone: dto.session_time_zone,
            locale: dto.locale,
            queued_at: dto.queued_at,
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
            error_code: None,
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
            state
                .chat_runs
                .entry(view.chat)
                .or_default()
                .follow(view.id, view.seq, view.status);
        }
        state.runs.insert(run_id, view);
    }

    let mut run_replies: HashMap<Id, Vec<(u32, neha::record::RunReply)>> = HashMap::new();
    let mut run_steers: HashMap<Id, Vec<(u32, Id)>> = HashMap::new();
    let mut wait_skips: HashMap<Id, Vec<(u32, neha::record::SkippedCall)>> = HashMap::new();
    let mut seen_run_entries: HashSet<(Id, String, String)> = HashSet::new();
    for row in &hot_projections.active_run_entries {
        let entry_label = format!("{}:{}:{}", row.run_id, row.entry_kind, row.entry_key);
        let run_id = parse_id("active_run_entries", &entry_label, "run_id", &row.run_id)?;
        if !seen_run_entries.insert((run_id, row.entry_kind.clone(), row.entry_key.clone())) {
            return Err(invalid(
                "active_run_entries",
                &entry_label,
                "duplicate active_run_entries key".to_owned(),
            ));
        }
        let require_parent = || {
            if !active_runs.contains(&run_id) {
                Err(invalid(
                    "active_run_entries",
                    &entry_label,
                    format!("parent active_run {run_id} is missing"),
                ))
            } else {
                Ok(())
            }
        };
        match row.entry_kind.as_str() {
            ActiveRunEntryRow::KIND_REPLY => {
                require_parent()?;
                let ordinal: u32 = row.entry_key.parse().map_err(|_| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        "reply entry_key is not a valid ordinal".to_owned(),
                    )
                })?;
                let dto: RunReplyDto = serde_json::from_str(&row.data_json).map_err(|error| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        format!("run_reply: {error}"),
                    )
                })?;
                if dto.run != run_id || dto.ordinal != ordinal || dto.reply.run != run_id {
                    return Err(invalid(
                        "active_run_entries",
                        &entry_label,
                        "run_reply identity disagrees with primary key".to_owned(),
                    ));
                }
                run_replies
                    .entry(run_id)
                    .or_default()
                    .push((ordinal, dto.reply));
            }
            ActiveRunEntryRow::KIND_STEER => {
                require_parent()?;
                let ordinal: u32 = row.entry_key.parse().map_err(|_| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        "steer entry_key is not a valid ordinal".to_owned(),
                    )
                })?;
                let dto: RunSteerDto = serde_json::from_str(&row.data_json).map_err(|error| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        format!("run_steer: {error}"),
                    )
                })?;
                if dto.run != run_id || dto.ordinal != ordinal {
                    return Err(invalid(
                        "active_run_entries",
                        &entry_label,
                        "run_steer identity disagrees with primary key".to_owned(),
                    ));
                }
                if let Some(seq) = dto.message_seq
                    && !dto.app_context.is_empty()
                {
                    state
                        .run_steer_contexts
                        .insert((run_id, dto.message), (seq, dto.app_context));
                }
                run_steers
                    .entry(run_id)
                    .or_default()
                    .push((ordinal, dto.message));
            }
            ActiveRunEntryRow::KIND_ANSWER => {
                require_parent()?;
                let dto: RunAnswerDto = serde_json::from_str(&row.data_json).map_err(|error| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        format!("run_answer: {error}"),
                    )
                })?;
                if dto.run != run_id
                    || row.entry_key != ActiveRunEntryRow::answer_key(dto.step, &dto.call)
                {
                    return Err(invalid(
                        "active_run_entries",
                        &entry_label,
                        "run_answer identity disagrees with primary key".to_owned(),
                    ));
                }
                let key = (dto.run, dto.step, dto.call);
                match dto.kind {
                    RunAnswerKind::Vault => {
                        let answer: String =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(
                                    "active_run_entries",
                                    &entry_label,
                                    format!("run_answer: {error}"),
                                )
                            })?;
                        state.vault_answers.insert(key, answer);
                    }
                    RunAnswerKind::Memory => {
                        let answer: String =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(
                                    "active_run_entries",
                                    &entry_label,
                                    format!("run_answer: {error}"),
                                )
                            })?;
                        state.memory_answers.insert(key, answer);
                    }
                    RunAnswerKind::Plan => {
                        let plan: Vec<PlanEntry> =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(
                                    "active_run_entries",
                                    &entry_label,
                                    format!("run_answer: {error}"),
                                )
                            })?;
                        state.plan_writes.insert(key, plan);
                    }
                    RunAnswerKind::Subagent => {
                        let answer: String =
                            serde_json::from_value(dto.value).map_err(|error| {
                                invalid(
                                    "active_run_entries",
                                    &entry_label,
                                    format!("run_answer: {error}"),
                                )
                            })?;
                        state.subagent_answers.insert(key, answer);
                    }
                }
            }
            ActiveRunEntryRow::KIND_REPLY_SEQ => {
                require_parent()?;
                let step: u32 = row.entry_key.parse().map_err(|_| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        "reply_seq entry_key is not a valid step".to_owned(),
                    )
                })?;
                let dto: ReplySeqDto = serde_json::from_str(&row.data_json).map_err(|error| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        format!("reply_seq: {error}"),
                    )
                })?;
                if dto.run != run_id || dto.step != step {
                    return Err(invalid(
                        "active_run_entries",
                        &entry_label,
                        "reply_seq identity disagrees with primary key".to_owned(),
                    ));
                }
                state.insert_reply_seq((dto.run, dto.step), dto.seq);
            }
            ActiveRunEntryRow::KIND_WAIT_SKIP => {
                require_parent()?;
                let ordinal: u32 = row.entry_key.parse().map_err(|_| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        "wait_skip entry_key is not a valid ordinal".to_owned(),
                    )
                })?;
                let dto: WaitSkipDto = serde_json::from_str(&row.data_json).map_err(|error| {
                    invalid(
                        "active_run_entries",
                        &entry_label,
                        format!("wait_skip: {error}"),
                    )
                })?;
                if dto.run != run_id || dto.ordinal != ordinal {
                    return Err(invalid(
                        "active_run_entries",
                        &entry_label,
                        "wait_skip identity disagrees with primary key".to_owned(),
                    ));
                }
                wait_skips
                    .entry(run_id)
                    .or_default()
                    .push((ordinal, dto.skipped));
            }
            ActiveRunEntryRow::KIND_LOCAL_RUN => {
                require_parent()?;
                state.local_runs.insert(run_id);
            }
            ActiveRunEntryRow::KIND_RUN_DENIED_CALLS => {
                require_parent()?;
                let calls: Vec<crate::state::DeniedCallKey> = serde_json::from_str(&row.data_json)
                    .map_err(|error| {
                        invalid(
                            "active_run_entries",
                            &entry_label,
                            format!("run_denied_calls: {error}"),
                        )
                    })?;
                state.run_denied_calls.insert(run_id, calls);
            }
            ActiveRunEntryRow::KIND_SCREEN_RUN => {
                state.screen_runs.insert(run_id);
            }
            ActiveRunEntryRow::KIND_APP_CONTROL_RUN => {
                let computer_id = parse_id(
                    "active_run_entries",
                    &entry_label,
                    "entry_key",
                    &row.entry_key,
                )?;
                state.app_control_runs.insert((run_id, computer_id));
            }
            ActiveRunEntryRow::KIND_RUN_APP_ACCESS | ActiveRunEntryRow::KIND_RUN_APP_FOREGROUND => {
                require_parent()?;
                let (computer_id, app_id): (Id, String) = serde_json::from_str(&row.entry_key)
                    .map_err(|error| {
                        invalid(
                            "active_run_entries",
                            &entry_label,
                            format!("app consent entry_key: {error}"),
                        )
                    })?;
                if row.entry_key != ActiveRunEntryRow::app_key(computer_id, &app_id) {
                    return Err(invalid(
                        "active_run_entries",
                        &entry_label,
                        "app consent identity disagrees with primary key".to_owned(),
                    ));
                }
                if row.entry_kind == ActiveRunEntryRow::KIND_RUN_APP_ACCESS {
                    state.run_app_access.insert((run_id, computer_id, app_id));
                } else {
                    state
                        .run_app_foreground
                        .insert((run_id, computer_id, app_id));
                }
            }
            other => {
                return Err(invalid(
                    "active_run_entries",
                    &entry_label,
                    format!("unknown active_run_entries kind {other}"),
                ));
            }
        }
    }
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

    // 1. Active Run steps (from `runs`) and actions + screenshot generations
    //    (from `run_actions`).
    let mut seen_runs = BTreeSet::new();
    let mut seen_action_ids = HashSet::new();
    let mut actions_by_run: HashMap<Id, Vec<(ActionView, Option<u64>)>> = HashMap::new();
    for action_row in &hot_projections.active_run_actions {
        let _seq = check_seq("run_actions", &action_row.action_id, "seq", action_row.seq)?;
        let run_id = parse_id(
            "run_actions",
            &action_row.action_id,
            "run_id",
            &action_row.run_id,
        )?;
        if !active_runs.contains(&run_id) {
            return Err(invalid(
                "run_actions",
                &action_row.action_id,
                format!("parent active_run {run_id} is missing"),
            ));
        }
        let action_id = parse_id(
            "run_actions",
            &action_row.action_id,
            "action_id",
            &action_row.action_id,
        )?;
        if !seen_action_ids.insert(action_id) {
            return Err(invalid(
                "run_actions",
                &action_row.action_id,
                format!("duplicate action id {action_id}"),
            ));
        }
        let generation = match action_row.screenshot_generation {
            Some(value) => Some(u64::try_from(value).map_err(|_| {
                invalid(
                    "run_actions",
                    &action_row.action_id,
                    format!("negative screenshot_generation {value}"),
                )
            })?),
            None => None,
        };
        let view = action_row
            .clone()
            .into_view()
            .map_err(|error| invalid("run_actions", &action_row.action_id, error.to_string()))?;
        actions_by_run
            .entry(run_id)
            .or_default()
            .push((view, generation));
    }
    for row in &hot_projections.active_runs {
        let _seq = check_seq("runs", &row.run_id, "seq", row.seq)?;
        let run_id = parse_id("runs", &row.run_id, "run_id", &row.run_id)?;
        if !seen_runs.insert(run_id) {
            return Err(invalid(
                "runs",
                &row.run_id,
                "duplicate active run_id".to_owned(),
            ));
        }
        let status: RunStatus =
            serde_json::from_value(serde_json::Value::String(row.status.clone()))
                .map_err(|error| invalid("runs", &row.run_id, format!("status: {error}")))?;
        if !status.is_active() {
            return Err(invalid(
                "runs",
                &row.run_id,
                "non-active run returned by active runs query".to_owned(),
            ));
        }
        let Some(run) = state.runs.get_mut(&run_id) else {
            return Err(invalid(
                "runs",
                &row.run_id,
                format!("parent active_run {run_id} is missing"),
            ));
        };
        if run.status != status {
            return Err(invalid(
                "runs",
                &row.run_id,
                format!(
                    "status {:?} disagrees with active_run entity status {:?}",
                    status, run.status
                ),
            ));
        }
        let step_dtos: Vec<StepDto> = serde_json::from_str(&row.steps_json)
            .map_err(|error| invalid("runs", &row.run_id, format!("steps_json: {error}")))?;
        let mut steps = Vec::with_capacity(step_dtos.len());
        for dto in step_dtos {
            if dto.run != run_id {
                return Err(invalid(
                    "runs",
                    &row.run_id,
                    format!("step run {} disagrees with run_id {run_id}", dto.run),
                ));
            }
            steps.push(StepView::from(dto));
        }
        let mut actions = Vec::new();
        if let Some(run_actions) = actions_by_run.remove(&run_id) {
            actions.reserve(run_actions.len());
            for (action, generation) in run_actions {
                if let Some(screenshot_gen) = generation {
                    state
                        .screenshot_generations
                        .insert(action.id, screenshot_gen);
                }
                actions.push(action);
            }
        }
        run.steps = steps;
        run.actions = actions;
    }
    if seen_runs != active_runs {
        let missing = active_runs
            .difference(&seen_runs)
            .next()
            .expect("sets differ and seen_runs is a subset of active_runs");
        return Err(invalid(
            "runs",
            &missing.to_string(),
            format!("active_run entity {missing} is missing from active runs"),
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

    // 3. Canonical core entities (`bots`, `computers`, `computer_grants`,
    //    `chats`, `groups`, `group_members`, `boards`, `board_grants`,
    //    `automations`).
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
                neha::surface::BotPicture::from_persisted_json(text)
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
        let starter_prompts = row
            .starter_prompts_json
            .as_deref()
            .map(|text| {
                serde_json::from_str::<Vec<String>>(text).map_err(|error| {
                    invalid(
                        "bots",
                        &row.bot_id,
                        format!("starter_prompts_json: {error}"),
                    )
                })
            })
            .transpose()?
            .unwrap_or_default();
        let view = BotView {
            id,
            owner,
            owner_memory_count: None,
            uses_personal_model: None,
            access,
            manage_bots: parse_bool("bots", &row.bot_id, "manage_bots", row.manage_bots)?,
            name: row.name.clone(),
            description: row.description.clone(),
            starter_prompts,
            instructions: row.instructions.clone(),
            working_dir: row.workspace_dir.clone(),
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
            mcp_bot_credentials: Vec::new(),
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
        let update_policy = row
            .update_policy
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar(
                    "computers",
                    &row.computer_id,
                    "update_policy",
                    text,
                ))
                .map_err(|error| {
                    invalid(
                        "computers",
                        &row.computer_id,
                        format!("update_policy: {error}"),
                    )
                })
            })
            .transpose()?;
        if update_policy.is_some() && row.kind != "local" {
            return Err(invalid(
                "computers",
                &row.computer_id,
                "only a Local Computer has an update policy".to_owned(),
            ));
        }
        // Application grants and the foreground policy belong only to a Local
        // Computer. A NULL or unreadable grant list reads as no grants, so a
        // corrupt row can never widen what a Bot may operate.
        let local = row.kind == "local";
        let app_grants: Vec<crate::state::ComputerAppGrantView> = if local {
            row.app_grants_json
                .as_deref()
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let require_foreground_consent = if local {
            row.require_foreground_consent.map(|value| value != 0)
        } else {
            None
        };
        let mut view = recorded_computer(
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
        // The stored policy is the owner's choice; a NULL column predates the
        // setting and keeps the default `Ask`.
        view.update_policy = update_policy;
        view.app_grants = app_grants;
        view.require_foreground_consent = require_foreground_consent;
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
        let work_plan = crate::store::read::decode_work_plan(
            row.work_plan_json.as_deref(),
            row.work_plan_updated_at,
            None,
        )
        .map_err(|error| invalid("chats", &row.chat_id, format!("work_plan: {error}")))?;
        let work_plan_summary = work_plan.as_ref().map(WorkPlanSummary::from);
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
            work_plan_summary,
            work_plan,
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
        let archived = parse_bool("groups", &row.group_id, "archived", row.archived)?;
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
            archived,
            has_archived_tasks: None,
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
            has_archived_tasks: None,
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

    for row in &hot_projections.automations {
        let work = parse_id("automations", &row.work_id, "work_id", &row.work_id)?;
        let bot = parse_id("automations", &row.work_id, "bot_id", &row.bot_id)?;
        let conversation = parse_id(
            "automations",
            &row.work_id,
            "conversation_id",
            &row.conversation_id,
        )?;
        let creator = parse_id("automations", &row.work_id, "creator_id", &row.creator_id)?;
        let trigger = serde_json::from_str(&row.trigger_json).map_err(|error| {
            invalid(
                "automations",
                &row.work_id,
                format!("trigger_json: {error}"),
            )
        })?;
        let prompt_author = row
            .prompt_author_id
            .as_deref()
            .map(|text| parse_id("automations", &row.work_id, "prompt_author_id", text))
            .transpose()?;
        let next_due = row
            .next_due
            .map(|micros| parse_timestamp("automations", &row.work_id, "next_due", micros))
            .transpose()?;
        let failures = u32::try_from(row.failures).map_err(|_| {
            invalid(
                "automations",
                &row.work_id,
                format!("failures {} is out of range", row.failures),
            )
        })?;
        let seq = check_seq("automations", &row.work_id, "seq", row.seq)?;
        let trigger_generation = u64::try_from(row.trigger_generation).map_err(|_| {
            invalid(
                "automations",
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
            .map(|text| parse_id("automations", &row.work_id, "last_failed_run_id", text))
            .transpose()?;
        let view = AutomationView {
            work,
            bot,
            conversation,
            creator,
            name: row.name.clone(),
            trigger,
            prompt: row.prompt.clone(),
            prompt_author,
            time_zone: row.time_zone.clone(),
            paused: parse_bool("automations", &row.work_id, "paused", row.paused)?,
            done: parse_bool("automations", &row.work_id, "done", row.done)?,
            next_due,
            failures,
            seq,
            trigger_generation,
            last_failed_run,
            fingerprint: row.fingerprint.clone(),
            can_manage: None,
            workday_calendar_known: None,
            webhook_secret_configured: false,
            webhook_queued_count: 0,
        };
        if state.automation.insert(work, view).is_some() {
            return Err(invalid(
                "automations",
                &row.work_id,
                "duplicate work_id".to_owned(),
            ));
        }
    }

    // 4. Canonical config, security, preference, consent, screen, and question
    //    tables.
    if hot_projections.space_settings.len() != 1 {
        return Err(format!(
            "required space_settings(singleton) row count is {}, expected 1",
            hot_projections.space_settings.len()
        ));
    }
    let mut roster_watermark: Option<Seq> = None;
    {
        let row = &hot_projections.space_settings[0];
        if row.singleton != "singleton" {
            return Err(invalid(
                "space_settings",
                &row.singleton,
                "singleton key must be 'singleton'".to_owned(),
            ));
        }
        let updated_seq = check_seq(
            "space_settings",
            &row.singleton,
            "updated_seq",
            row.updated_seq,
        )?;
        if updated_seq > Seq::ZERO {
            roster_watermark =
                Some(roster_watermark.map_or(updated_seq, |cur| cur.max(updated_seq)));
        }
        state.default_thinking = row
            .default_thinking
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar(
                    "space_settings",
                    &row.singleton,
                    "default_thinking",
                    text,
                ))
                .map_err(|error| {
                    invalid(
                        "space_settings",
                        &row.singleton,
                        format!("default_thinking: {error}"),
                    )
                })
            })
            .transpose()?;
        state.review_model = row
            .review_model_id
            .as_deref()
            .map(|text| parse_id("space_settings", &row.singleton, "review_model_id", text))
            .transpose()?;
        state.welcome_bot_setting = row
            .welcome_bot_setting
            .map(|raw| parse_bool("space_settings", &row.singleton, "welcome_bot_setting", raw))
            .transpose()?;
        state.automations_paused = parse_bool(
            "space_settings",
            &row.singleton,
            "automations_paused",
            row.automations_paused,
        )?;
        state.allow_personal_providers_setting = row
            .allow_personal_providers_setting
            .map(|raw| {
                parse_bool(
                    "space_settings",
                    &row.singleton,
                    "allow_personal_providers_setting",
                    raw,
                )
            })
            .transpose()?;
        state.space_web_search = row
            .web_search_json
            .as_deref()
            .map(|text| {
                serde_json::from_str::<neha::surface::StoredWebSearchConfig>(text).map_err(
                    |error| {
                        invalid(
                            "space_settings",
                            &row.singleton,
                            format!("web_search_json: {error}"),
                        )
                    },
                )
            })
            .transpose()?;
        state.desktop_quotas = row
            .desktop_quotas_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid(
                        "space_settings",
                        &row.singleton,
                        format!("desktop_quotas_json: {error}"),
                    )
                })
            })
            .transpose()?;
        state.space_limits = row
            .limits_json
            .as_deref()
            .map(|text| {
                let limits = serde_json::from_str::<neha::config::SpaceLimitsOverride>(text)
                    .map_err(|error| {
                        invalid(
                            "space_settings",
                            &row.singleton,
                            format!("limits_json: {error}"),
                        )
                    })?;
                if !limits.is_in_range() {
                    return Err(invalid(
                        "space_settings",
                        &row.singleton,
                        "limits_json has an out-of-range concurrency limit".to_owned(),
                    ));
                }
                Ok((!limits.is_empty()).then_some(limits))
            })
            .transpose()?
            .flatten();
        state.user_order = serde_json::from_str(&row.user_order_json).map_err(|error| {
            invalid(
                "space_settings",
                &row.singleton,
                format!("user_order_json: {error}"),
            )
        })?;
        state.computer_order = serde_json::from_str(&row.computer_order_json).map_err(|error| {
            invalid(
                "space_settings",
                &row.singleton,
                format!("computer_order_json: {error}"),
            )
        })?;
        state.group_order = serde_json::from_str(&row.group_order_json).map_err(|error| {
            invalid(
                "space_settings",
                &row.singleton,
                format!("group_order_json: {error}"),
            )
        })?;
    }

    for row in &hot_projections.space_users {
        let id = parse_id("space_users", &row.user_id, "user_id", &row.user_id)?;
        let role =
            serde_json::from_value(parse_scalar("space_users", &row.user_id, "role", &row.role))
                .map_err(|error| invalid("space_users", &row.user_id, format!("role: {error}")))?;
        let updated_seq = check_seq("space_users", &row.user_id, "updated_seq", row.updated_seq)?;
        if updated_seq > Seq::ZERO {
            roster_watermark =
                Some(roster_watermark.map_or(updated_seq, |cur| cur.max(updated_seq)));
        }
        let view = UserView {
            id,
            display_name: row.display_name.clone(),
            role,
            authenticator: parse_bool(
                "space_users",
                &row.user_id,
                "authenticator",
                row.authenticator,
            )?,
        };
        if state.users.insert(id, view).is_some() {
            return Err(invalid(
                "space_users",
                &row.user_id,
                "duplicate user_id".to_owned(),
            ));
        }
    }

    for row in &hot_projections.providers {
        let id = parse_id(
            "providers",
            &row.provider_id,
            "provider_id",
            &row.provider_id,
        )?;
        let discovery_mode = row
            .discovery_mode
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar(
                    "providers",
                    &row.provider_id,
                    "discovery_mode",
                    text,
                ))
                .map_err(|error| {
                    invalid(
                        "providers",
                        &row.provider_id,
                        format!("discovery_mode: {error}"),
                    )
                })
            })
            .transpose()?;
        let owner = row
            .owner_id
            .as_deref()
            .map(|text| parse_id("providers", &row.provider_id, "owner_id", text))
            .transpose()?;
        let scope = serde_json::from_value(parse_scalar(
            "providers",
            &row.provider_id,
            "scope",
            &row.scope,
        ))
        .map_err(|error| invalid("providers", &row.provider_id, format!("scope: {error}")))?;
        let enabled = row
            .enabled
            .map(|raw| parse_bool("providers", &row.provider_id, "enabled", raw))
            .transpose()?;
        let view = ProviderView {
            id,
            protocol: row.protocol.clone(),
            base_url: row.base_url.clone(),
            vendor: row.vendor.clone(),
            metadata_vendor: row.metadata_vendor.clone(),
            discovery_mode,
            owner,
            scope,
            name: row.name.clone(),
            enabled,
        };
        if state.providers.insert(id, view).is_some() {
            return Err(invalid(
                "providers",
                &row.provider_id,
                "duplicate provider_id".to_owned(),
            ));
        }
    }

    for row in &hot_projections.models {
        let id = parse_id("models", &row.model_id, "model_id", &row.model_id)?;
        let provider = parse_id("models", &row.model_id, "provider_id", &row.provider_id)?;
        let context_limit = parse_u32("models", &row.model_id, "context_limit", row.context_limit)?;
        let max_output = parse_u32("models", &row.model_id, "max_output", row.max_output)?;
        let thinking = row
            .thinking_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("models", &row.model_id, format!("thinking_json: {error}"))
                })
            })
            .transpose()?;
        let thinking_levels = serde_json::from_str(&row.thinking_levels_json).map_err(|error| {
            invalid(
                "models",
                &row.model_id,
                format!("thinking_levels_json: {error}"),
            )
        })?;
        let source = row
            .source_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("models", &row.model_id, format!("source_json: {error}"))
                })
            })
            .transpose()?;
        let overrides = row
            .overrides_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("models", &row.model_id, format!("overrides_json: {error}"))
                })
            })
            .transpose()?;
        let metadata_unavailable = row
            .metadata_unavailable
            .map(|raw| parse_bool("models", &row.model_id, "metadata_unavailable", raw))
            .transpose()?;
        let field_sources = row
            .field_sources_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid(
                        "models",
                        &row.model_id,
                        format!("field_sources_json: {error}"),
                    )
                })
            })
            .transpose()?;
        let pricing = row
            .pricing_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid("models", &row.model_id, format!("pricing_json: {error}"))
                })
            })
            .transpose()?;
        let scope =
            serde_json::from_value(parse_scalar("models", &row.model_id, "scope", &row.scope))
                .map_err(|error| invalid("models", &row.model_id, format!("scope: {error}")))?;
        // The Model table stores no speech column; the persisted field
        // sources and overrides carry any explicit role, with the name and
        // projected protocol as the fallback, so a hydrated State classifies
        // exactly as a replay does.
        let protocol = state
            .providers
            .get(&provider)
            .and_then(|source| recorded_protocol(&source.protocol));
        let speech = speech_role_of_recorded(
            &row.name,
            protocol,
            overrides.as_ref(),
            field_sources.as_ref(),
        );
        let realtime = realtime_dialog_of(&row.name, protocol);
        let view = ModelView {
            id,
            provider,
            name: row.name.clone(),
            context_limit,
            max_output,
            reads_images: parse_bool("models", &row.model_id, "reads_images", row.reads_images)?,
            thinks: parse_bool("models", &row.model_id, "thinks", row.thinks)?,
            tools: parse_bool("models", &row.model_id, "tools", row.tools)?
                && realtime.is_none()
                && speech.is_none(),
            thinking,
            thinking_levels,
            source,
            overrides,
            display_name: row.display_name.clone(),
            status: row.status.clone(),
            release_date: row.release_date.clone(),
            speech,
            realtime,
            metadata_unavailable,
            field_sources,
            pricing,
            scope,
            is_default: parse_bool("models", &row.model_id, "is_default", row.is_default)?,
        };
        if state.models.insert(id, view).is_some() {
            return Err(invalid(
                "models",
                &row.model_id,
                "duplicate model_id".to_owned(),
            ));
        }
    }

    let mut rules: Vec<(u32, RuleView)> = Vec::with_capacity(hot_projections.approval_rules.len());
    let mut seen_rule_ids = HashSet::new();
    for row in &hot_projections.approval_rules {
        let rule = parse_id("approval_rules", &row.rule_id, "rule_id", &row.rule_id)?;
        if !seen_rule_ids.insert(rule) {
            return Err(invalid(
                "approval_rules",
                &row.rule_id,
                "duplicate rule_id".to_owned(),
            ));
        }
        let bot = parse_id("approval_rules", &row.rule_id, "bot_id", &row.bot_id)?;
        let user = parse_id("approval_rules", &row.rule_id, "user_id", &row.user_id)?;
        let effect = serde_json::from_value(parse_scalar(
            "approval_rules",
            &row.rule_id,
            "effect",
            &row.effect,
        ))
        .map_err(|error| invalid("approval_rules", &row.rule_id, format!("effect: {error}")))?;
        let server = row
            .server_id
            .as_deref()
            .map(|text| parse_id("approval_rules", &row.rule_id, "server_id", text))
            .transpose()?;
        let skill = row
            .skill_id
            .as_deref()
            .map(|text| parse_id("approval_rules", &row.rule_id, "skill_id", text))
            .transpose()?;
        let app_computer = row
            .app_computer_id
            .as_deref()
            .map(|text| parse_id("approval_rules", &row.rule_id, "app_computer_id", text))
            .transpose()?;
        let computer = row
            .computer_id
            .as_deref()
            .map(|text| parse_id("approval_rules", &row.rule_id, "computer_id", text))
            .transpose()?;
        let seq = check_seq("approval_rules", &row.rule_id, "seq", row.seq)?;
        let ordinal = parse_u32("approval_rules", &row.rule_id, "ordinal", row.ordinal)?;
        rules.push((
            ordinal,
            RuleView {
                rule,
                bot,
                user,
                effect,
                tool: row.tool.clone(),
                command_prefix: row.command_prefix.clone(),
                path_prefix: row.path_prefix.clone(),
                server,
                skill,
                script: row.script.clone(),
                screen: parse_bool("approval_rules", &row.rule_id, "screen", row.screen)?,
                app_computer,
                computer,
                seq,
            },
        ));
    }
    rules.sort_by_key(|(ordinal, _)| *ordinal);
    state.rules = rules.into_iter().map(|(_, v)| v).collect();

    let mut skills: Vec<(u32, SkillView)> = Vec::with_capacity(hot_projections.skills.len());
    let mut seen_skill_ids = HashSet::new();
    for row in &hot_projections.skills {
        let id = parse_id("skills", &row.skill_id, "skill_id", &row.skill_id)?;
        if !seen_skill_ids.insert(id) {
            return Err(invalid(
                "skills",
                &row.skill_id,
                "duplicate skill_id".to_owned(),
            ));
        }
        let library: SkillLibrary = serde_json::from_value(parse_scalar(
            "skills",
            &row.skill_id,
            "library",
            &row.library,
        ))
        .map_err(|error| invalid("skills", &row.skill_id, format!("library: {error}")))?;
        let bot = row
            .bot_id
            .as_deref()
            .map(|text| parse_id("skills", &row.skill_id, "bot_id", text))
            .transpose()?;
        match library {
            SkillLibrary::Space if bot.is_none() => {}
            SkillLibrary::Bot if bot.is_some() => {}
            _ => {
                return Err(invalid(
                    "skills",
                    &row.skill_id,
                    "a Skill library and Bot identity must agree".to_owned(),
                ));
            }
        }
        let scripts_json: serde_json::Value = serde_json::from_str(&row.scripts_json)
            .map_err(|error| invalid("skills", &row.skill_id, format!("scripts_json: {error}")))?;
        let (scripts, script_safety_history) = if scripts_json.is_array() {
            (
                serde_json::from_value(scripts_json).map_err(|error| {
                    invalid("skills", &row.skill_id, format!("scripts_json: {error}"))
                })?,
                std::collections::BTreeMap::new(),
            )
        } else {
            #[derive(serde::Deserialize)]
            struct StoredSkillScripts {
                scripts: Vec<neha::record::SkillScript>,
                #[serde(default)]
                script_safety_history:
                    std::collections::BTreeMap<String, crate::state::ScriptSafetyRecord>,
            }
            let stored: StoredSkillScripts =
                serde_json::from_value(scripts_json).map_err(|error| {
                    invalid("skills", &row.skill_id, format!("scripts_json: {error}"))
                })?;
            (stored.scripts, stored.script_safety_history)
        };
        let references = serde_json::from_str(&row.references_json).map_err(|error| {
            invalid("skills", &row.skill_id, format!("references_json: {error}"))
        })?;
        let assets = serde_json::from_str(&row.assets_json)
            .map_err(|error| invalid("skills", &row.skill_id, format!("assets_json: {error}")))?;
        let by = parse_id("skills", &row.skill_id, "by_user_id", &row.by_user_id)?;
        let plugin = row
            .plugin_id
            .as_deref()
            .map(|text| parse_id("skills", &row.skill_id, "plugin_id", text))
            .transpose()?;
        let seq = check_seq("skills", &row.skill_id, "seq", row.seq)?;
        let ordinal = parse_u32("skills", &row.skill_id, "ordinal", row.ordinal)?;
        skills.push((
            ordinal,
            SkillView {
                id,
                library,
                bot,
                name: row.name.clone(),
                description: row.description.clone(),
                body: row.body.clone(),
                scripts,
                script_safety_history,
                references,
                assets,
                by,
                plugin,
                seq,
            },
        ));
    }
    skills.sort_by_key(|(ordinal, _)| *ordinal);
    state.skills = skills.into_iter().map(|(_, v)| v).collect();

    let mut mcps: Vec<(u32, McpServerView)> = Vec::with_capacity(hot_projections.mcps.len());
    let mut seen_mcp_ids = HashSet::new();
    for row in &hot_projections.mcps {
        let server = parse_id("mcps", &row.server_id, "server_id", &row.server_id)?;
        if !seen_mcp_ids.insert(server) {
            return Err(invalid(
                "mcps",
                &row.server_id,
                "duplicate server_id".to_owned(),
            ));
        }
        let args = serde_json::from_str(&row.args_json)
            .map_err(|error| invalid("mcps", &row.server_id, format!("args_json: {error}")))?;
        let env = serde_json::from_str(&row.env_json)
            .map_err(|error| invalid("mcps", &row.server_id, format!("env_json: {error}")))?;
        let scope: McpScope =
            serde_json::from_value(parse_scalar("mcps", &row.server_id, "scope", &row.scope))
                .map_err(|error| invalid("mcps", &row.server_id, format!("scope: {error}")))?;
        let user = row
            .user_id
            .as_deref()
            .map(|text| parse_id("mcps", &row.server_id, "user_id", text))
            .transpose()?;
        let scope_ok = match scope {
            McpScope::Space => user.is_none(),
            McpScope::User => user.is_some(),
        };
        if !scope_ok {
            return Err(invalid(
                "mcps",
                &row.server_id,
                "an MCP scope and User identity must agree".to_owned(),
            ));
        }
        let by = parse_id("mcps", &row.server_id, "by_user_id", &row.by_user_id)?;
        let plugin = row
            .plugin_id
            .as_deref()
            .map(|text| parse_id("mcps", &row.server_id, "plugin_id", text))
            .transpose()?;
        let headers = serde_json::from_str(&row.headers_json)
            .map_err(|error| invalid("mcps", &row.server_id, format!("headers_json: {error}")))?;
        let oauth_client = row
            .oauth_client_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid(
                        "mcps",
                        &row.server_id,
                        format!("oauth_client_json: {error}"),
                    )
                })
            })
            .transpose()?;
        let user_oauth_clients = match row.user_oauth_clients_json.as_deref() {
            Some(text) => serde_json::from_str(text).map_err(|error| {
                invalid(
                    "mcps",
                    &row.server_id,
                    format!("user_oauth_clients_json: {error}"),
                )
            })?,
            None => std::collections::BTreeMap::new(),
        };
        let seq = check_seq("mcps", &row.server_id, "seq", row.seq)?;
        let ordinal = parse_u32("mcps", &row.server_id, "ordinal", row.ordinal)?;
        mcps.push((
            ordinal,
            McpServerView {
                server,
                name: row.name.clone(),
                url: row.url.clone(),
                command: row.command.clone(),
                args,
                env,
                cwd: row.cwd.clone(),
                data_cwd: parse_bool("mcps", &row.server_id, "data_cwd", row.data_cwd)?,
                scope,
                user,
                by,
                plugin,
                headers,
                oauth_client,
                user_oauth_clients,
                auth_required: parse_bool(
                    "mcps",
                    &row.server_id,
                    "auth_required",
                    row.auth_required,
                )?,
                seq,
            },
        ));
    }
    mcps.sort_by_key(|(ordinal, _)| *ordinal);
    state.mcps = mcps.into_iter().map(|(_, v)| v).collect();

    let mut plugins: Vec<(u32, PluginView)> = Vec::with_capacity(hot_projections.plugins.len());
    let mut seen_plugin_ids = HashSet::new();
    for row in &hot_projections.plugins {
        let plugin = parse_id("plugins", &row.plugin_id, "plugin_id", &row.plugin_id)?;
        if !seen_plugin_ids.insert(plugin) {
            return Err(invalid(
                "plugins",
                &row.plugin_id,
                "duplicate plugin_id".to_owned(),
            ));
        }
        let servers_json: serde_json::Value =
            serde_json::from_str(&row.servers_json).map_err(|error| {
                invalid("plugins", &row.plugin_id, format!("servers_json: {error}"))
            })?;
        let (servers, mcp_outgoing_drafts, mcp_outgoing_drafts_forced) = if servers_json.is_array()
        {
            (
                serde_json::from_value(servers_json).map_err(|error| {
                    invalid("plugins", &row.plugin_id, format!("servers_json: {error}"))
                })?,
                std::collections::BTreeMap::new(),
                false,
            )
        } else {
            #[derive(serde::Deserialize)]
            struct StoredPluginServers {
                servers: Vec<Id>,
                #[serde(default)]
                mcp_outgoing_drafts:
                    std::collections::BTreeMap<String, neha::record::OutgoingDraftSpec>,
                #[serde(default)]
                mcp_outgoing_drafts_forced: bool,
            }
            let stored: StoredPluginServers =
                serde_json::from_value(servers_json).map_err(|error| {
                    invalid("plugins", &row.plugin_id, format!("servers_json: {error}"))
                })?;
            (
                stored.servers,
                stored.mcp_outgoing_drafts,
                stored.mcp_outgoing_drafts_forced,
            )
        };
        let skills = serde_json::from_str(&row.skills_json)
            .map_err(|error| invalid("plugins", &row.plugin_id, format!("skills_json: {error}")))?;
        let skipped = serde_json::from_str(&row.skipped_json).map_err(|error| {
            invalid("plugins", &row.plugin_id, format!("skipped_json: {error}"))
        })?;
        let seq = check_seq("plugins", &row.plugin_id, "seq", row.seq)?;
        let ordinal = parse_u32("plugins", &row.plugin_id, "ordinal", row.ordinal)?;
        plugins.push((
            ordinal,
            PluginView {
                plugin,
                name: row.name.clone(),
                version: row.version.clone(),
                digest: row.digest.clone(),
                commit: row.commit_sha.clone(),
                source: row.source.clone(),
                source_identity: row.source_identity.clone(),
                enabled: parse_bool("plugins", &row.plugin_id, "enabled", row.enabled)?,
                servers,
                skills,
                mcp_outgoing_drafts,
                mcp_outgoing_drafts_forced,
                skipped,
                seq,
            },
        ));
    }
    plugins.sort_by_key(|(ordinal, _)| *ordinal);
    state.plugins = plugins.into_iter().map(|(_, v)| v).collect();

    let mut vault: Vec<(u32, VaultView)> = Vec::with_capacity(hot_projections.vault_entries.len());
    let mut seen_vault_ids = HashSet::new();
    for row in &hot_projections.vault_entries {
        let entry = parse_id("vault_entries", &row.entry_id, "entry_id", &row.entry_id)?;
        if !seen_vault_ids.insert(entry) {
            return Err(invalid(
                "vault_entries",
                &row.entry_id,
                "duplicate entry_id".to_owned(),
            ));
        }
        let owner = parse_id("vault_entries", &row.entry_id, "owner_id", &row.owner_id)?;
        let kind = serde_json::from_value(parse_scalar(
            "vault_entries",
            &row.entry_id,
            "kind",
            &row.kind,
        ))
        .map_err(|error| invalid("vault_entries", &row.entry_id, format!("kind: {error}")))?;
        let bots: VaultBots = serde_json::from_str(&row.bots_json).map_err(|error| {
            invalid(
                "vault_entries",
                &row.entry_id,
                format!("bots_json: {error}"),
            )
        })?;
        if let VaultBots::Chosen(chosen) = &bots
            && (chosen.len() > 64
                || chosen.iter().copied().collect::<BTreeSet<_>>().len() != chosen.len())
        {
            return Err(invalid(
                "vault_entries",
                &row.entry_id,
                "a Vault entry must allow all Bots or a unique list of at most 64".to_owned(),
            ));
        }
        let template = row
            .template
            .as_deref()
            .map(|text| {
                serde_json::from_value(parse_scalar(
                    "vault_entries",
                    &row.entry_id,
                    "template",
                    text,
                ))
                .map_err(|error| {
                    invalid("vault_entries", &row.entry_id, format!("template: {error}"))
                })
            })
            .transpose()?;
        let schema = row
            .schema_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid(
                        "vault_entries",
                        &row.entry_id,
                        format!("schema_json: {error}"),
                    )
                })
            })
            .transpose()?;
        let values = row
            .values_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid(
                        "vault_entries",
                        &row.entry_id,
                        format!("values_json: {error}"),
                    )
                })
            })
            .transpose()?;
        let ephemeral_run = row
            .ephemeral_run_id
            .as_deref()
            .map(|text| parse_id("vault_entries", &row.entry_id, "ephemeral_run_id", text))
            .transpose()?;
        let sealed = row
            .sealed_id
            .as_deref()
            .map(|text| parse_id("vault_entries", &row.entry_id, "sealed_id", text))
            .transpose()?;
        let seq = check_seq("vault_entries", &row.entry_id, "seq", row.seq)?;
        let ordinal = parse_u32("vault_entries", &row.entry_id, "ordinal", row.ordinal)?;
        match (row.last_used_at, row.last_used_by_bot_id.as_deref()) {
            (Some(micros), Some(bot_text)) => {
                let at = parse_timestamp("vault_entries", &row.entry_id, "last_used_at", micros)?;
                let bot = parse_id(
                    "vault_entries",
                    &row.entry_id,
                    "last_used_by_bot_id",
                    bot_text,
                )?;
                state.insert_vault_last_use(entry, (at, bot));
            }
            (None, None) => {}
            _ => {
                return Err(invalid(
                    "vault_entries",
                    &row.entry_id,
                    "last_used_at and last_used_by_bot_id must both be present or both null"
                        .to_owned(),
                ));
            }
        }
        vault.push((
            ordinal,
            VaultView {
                entry,
                owner,
                kind,
                name: row.name.clone(),
                label: row.label.clone(),
                hint: row.hint.clone(),
                bots,
                template,
                schema,
                values,
                ephemeral_run,
                sealed,
                seq,
            },
        ));
    }
    vault.sort_by_key(|(ordinal, _)| *ordinal);
    state.vault = vault.into_iter().map(|(_, v)| v).collect();

    let mut seen_pref_users = HashSet::new();
    for row in &hot_projections.user_preferences {
        let user = parse_id("user_preferences", &row.user_id, "user_id", &row.user_id)?;
        if !seen_pref_users.insert(user) {
            return Err(invalid(
                "user_preferences",
                &row.user_id,
                "duplicate user_id".to_owned(),
            ));
        }
        if let Some(mode_text) = row.in_flight_mode.as_deref() {
            let mode = serde_json::from_value(parse_scalar(
                "user_preferences",
                &row.user_id,
                "in_flight_mode",
                mode_text,
            ))
            .map_err(|error| {
                invalid(
                    "user_preferences",
                    &row.user_id,
                    format!("in_flight_mode: {error}"),
                )
            })?;
            state.in_flight_modes.insert(user, mode);
        }
        if let Some(mode_text) = row.approval_mode.as_deref() {
            let mode = serde_json::from_value(parse_scalar(
                "user_preferences",
                &row.user_id,
                "approval_mode",
                mode_text,
            ))
            .map_err(|error| {
                invalid(
                    "user_preferences",
                    &row.user_id,
                    format!("approval_mode: {error}"),
                )
            })?;
            state.approval_modes.insert(user, mode);
        }
        if let Some(bot_text) = row.primary_bot_id.as_deref() {
            let bot = parse_id("user_preferences", &row.user_id, "primary_bot_id", bot_text)?;
            state.primary_bots.insert(user, bot);
        }
        if parse_bool(
            "user_preferences",
            &row.user_id,
            "primary_bot_initialized",
            row.primary_bot_initialized,
        )? {
            state.primary_bot_initialized.insert(user);
        }
        if let Some(web_search_json) = row.web_search_json.as_deref() {
            let config =
                serde_json::from_str::<neha::surface::StoredWebSearchConfig>(web_search_json)
                    .map_err(|error| {
                        invalid(
                            "user_preferences",
                            &row.user_id,
                            format!("web_search_json: {error}"),
                        )
                    })?;
            state.user_web_search.insert(user, config);
        }
    }

    for row in &hot_projections.notification_mutes {
        let user = parse_id("notification_mutes", &row.user_id, "user_id", &row.user_id)?;
        let scope = serde_json::from_str(&row.scope_json).map_err(|error| {
            invalid(
                "notification_mutes",
                &row.user_id,
                format!("scope_json: {error}"),
            )
        })?;
        let muted = parse_bool("notification_mutes", &row.user_id, "muted", row.muted)?;
        // Older records stored an unmute as a `false` row. The current reducer
        // removes the key instead, so skip legacy tombstones to keep hydrated
        // Hot state identical to full replay.
        if !muted {
            continue;
        }
        if state
            .notification_mutes
            .insert((user, scope), muted)
            .is_some()
        {
            return Err(invalid(
                "notification_mutes",
                &row.user_id,
                "duplicate notification mute".to_owned(),
            ));
        }
    }

    for row in &hot_projections.approval_exceptions {
        let user = parse_id("approval_exceptions", &row.user_id, "user_id", &row.user_id)?;
        // A removed User's exceptions leave the roster with the User; an
        // orphaned row is skipped so hydrated state matches replay.
        if !state.users.contains_key(&user) {
            continue;
        }
        if row.id.is_empty() {
            return Err(invalid(
                "approval_exceptions",
                &row.user_id,
                "id is empty".to_owned(),
            ));
        }
        let effect: RuleEffect = serde_json::from_value(parse_scalar(
            "approval_exceptions",
            &row.id,
            "effect",
            &row.effect,
        ))
        .map_err(|error| invalid("approval_exceptions", &row.id, format!("effect: {error}")))?;
        let enabled = parse_bool("approval_exceptions", &row.id, "enabled", row.enabled)?;
        if row.id == BUILTIN_PAYMENTS_EXCEPTION_ID
            && (enabled || effect != RuleEffect::Ask || !row.text.is_empty() || row.created_at != 0)
        {
            return Err(invalid(
                "approval_exceptions",
                &row.id,
                "the built-in payment exception is stored only as its canonical disabled override"
                    .to_owned(),
            ));
        }
        let view = ApprovalExceptionView {
            id: row.id.clone(),
            effect,
            text: row.text.clone(),
            enabled,
            created_at: row.created_at,
        };
        if state
            .insert_approval_exception((user, row.id.clone()), view)
            .is_some()
        {
            return Err(invalid(
                "approval_exceptions",
                &row.id,
                "duplicate approval exception".to_owned(),
            ));
        }
    }

    for row in &hot_projections.labs_overrides {
        let scope = match row.scope.as_str() {
            "space" => neha::flags::LabsScope::Space,
            "user" => neha::flags::LabsScope::User,
            other => {
                return Err(invalid(
                    "labs_overrides",
                    &row.flag_key,
                    format!("unknown scope `{other}`"),
                ));
            }
        };
        let user_id = match scope {
            neha::flags::LabsScope::Space => {
                if !row.user_id.is_empty() {
                    return Err(invalid(
                        "labs_overrides",
                        &row.flag_key,
                        "space-scoped override must have empty user_id".to_owned(),
                    ));
                }
                None
            }
            neha::flags::LabsScope::User => {
                let uid = parse_id("labs_overrides", &row.flag_key, "user_id", &row.user_id)?;
                // A removed User's Labs overrides leave the roster with the User;
                // an orphaned row (e.g. from an N-1 UserRemoved) is skipped so
                // hydrated state matches replay.
                if !state.users.contains_key(&uid) {
                    continue;
                }
                Some(uid)
            }
        };
        if !neha::flags::is_valid_flag_key(&row.flag_key) {
            return Err(invalid(
                "labs_overrides",
                &row.flag_key,
                "invalid flag_key".to_owned(),
            ));
        }
        let enabled = parse_bool("labs_overrides", &row.flag_key, "enabled", row.enabled)?;
        if state
            .insert_labs_override(
                (scope, user_id, row.flag_key.clone()),
                LabsOverrideRecord {
                    enabled,
                    updated_seq: row.updated_seq,
                },
            )
            .is_some()
        {
            return Err(invalid(
                "labs_overrides",
                &row.flag_key,
                "duplicate labs override".to_owned(),
            ));
        }
    }

    for row in &hot_projections.first_use_consents {
        let bot = parse_id("first_use_consents", &row.bot_id, "bot_id", &row.bot_id)?;
        let user = parse_id("first_use_consents", &row.user_id, "user_id", &row.user_id)?;
        let computer = parse_id(
            "first_use_consents",
            &row.computer_id,
            "computer_id",
            &row.computer_id,
        )?;
        if !state.first_use_allowed.insert((bot, user, computer)) {
            return Err(invalid(
                "first_use_consents",
                &format!("{bot}:{user}:{computer}"),
                "duplicate first_use consent".to_owned(),
            ));
        }
    }

    for row in &hot_projections.script_run_consents {
        let bot = parse_id("script_run_consents", &row.bot_id, "bot_id", &row.bot_id)?;
        let user = parse_id("script_run_consents", &row.user_id, "user_id", &row.user_id)?;
        let skill = parse_id(
            "script_run_consents",
            &row.skill_id,
            "skill_id",
            &row.skill_id,
        )?;
        if !state
            .script_runs
            .insert((bot, user, skill, row.script.clone()))
        {
            return Err(invalid(
                "script_run_consents",
                &format!("{bot}:{user}:{skill}:{}", row.script),
                "duplicate script_run consent".to_owned(),
            ));
        }
    }

    for row in &hot_projections.owner_computer_consents {
        let owner = parse_id(
            "owner_computer_consents",
            &row.owner_id,
            "owner_id",
            &row.owner_id,
        )?;
        let computer = parse_id(
            "owner_computer_consents",
            &row.computer_id,
            "computer_id",
            &row.computer_id,
        )?;
        if !state.owner_computer_allowed.insert((owner, computer)) {
            return Err(invalid(
                "owner_computer_consents",
                &format!("{owner}:{computer}"),
                "duplicate owner_computer consent".to_owned(),
            ));
        }
    }

    let mut seen_screen_gens = HashSet::new();
    for row in &hot_projections.screen_generations {
        let computer = parse_id(
            "screen_generations",
            &row.computer_id,
            "computer_id",
            &row.computer_id,
        )?;
        let bot = if row.bot_key.is_empty() {
            None
        } else {
            Some(parse_id(
                "screen_generations",
                &row.computer_id,
                "bot_key",
                &row.bot_key,
            )?)
        };
        let generation = u64::try_from(row.generation).map_err(|_| {
            invalid(
                "screen_generations",
                &row.computer_id,
                format!("generation {} is negative", row.generation),
            )
        })?;
        if !seen_screen_gens.insert((computer, bot)) {
            return Err(invalid(
                "screen_generations",
                &row.computer_id,
                "duplicate screen_generation key".to_owned(),
            ));
        }
        *state.screen_generation_entry_or_default((computer, bot)) = generation;
    }

    let mut seen_screen_moves = HashSet::new();
    for row in &hot_projections.screen_moves {
        let bot = parse_id("screen_moves", &row.bot_id, "bot_id", &row.bot_id)?;
        let from_computer = parse_id(
            "screen_moves",
            &row.bot_id,
            "from_computer_id",
            &row.from_computer_id,
        )?;
        if !seen_screen_moves.insert(bot) {
            return Err(invalid(
                "screen_moves",
                &row.bot_id,
                "duplicate bot_id".to_owned(),
            ));
        }
        state.insert_screen_moved_from(bot, from_computer);
    }

    for row in &hot_projections.active_questions {
        let question = parse_id(
            "questions",
            &row.question_id,
            "question_id",
            &row.question_id,
        )?;
        let message = parse_id(
            "questions",
            &row.question_id,
            "message_id",
            row.message_id.as_deref().ok_or_else(|| {
                invalid(
                    "questions",
                    &row.question_id,
                    "message_id is missing".to_owned(),
                )
            })?,
        )?;
        let run = parse_id("questions", &row.question_id, "run_id", &row.run_id)?;
        let chat = parse_id("questions", &row.question_id, "chat_id", &row.chat_id)?;
        let bot = parse_id("questions", &row.question_id, "bot_id", &row.bot_id)?;
        let acting = parse_id("questions", &row.question_id, "acting_id", &row.acting_id)?;
        let step = parse_u32("questions", &row.question_id, "step", row.step)?;
        let index = parse_u32("questions", &row.question_id, "call_index", row.call_index)?;
        let input = serde_json::from_str(&row.input_json).map_err(|error| {
            invalid(
                "questions",
                &row.question_id,
                format!("input_json: {error}"),
            )
        })?;
        let decision = row
            .decision_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid(
                        "questions",
                        &row.question_id,
                        format!("decision_json: {error}"),
                    )
                })
            })
            .transpose()?;
        let answer = row
            .answer_id
            .as_deref()
            .map(|text| parse_id("questions", &row.question_id, "answer_id", text))
            .transpose()?;
        let expired = parse_bool("questions", &row.question_id, "expired", row.expired)?;
        let closed = parse_bool("questions", &row.question_id, "closed", row.closed)?;
        let expires_at = row
            .expires_at
            .map(|micros| parse_timestamp("questions", &row.question_id, "expires_at", micros))
            .transpose()?;
        let seq = check_seq("questions", &row.question_id, "seq", row.seq)?;
        let answer_app_context_seq = row
            .answer_app_context_seq
            .map(|raw| check_seq("questions", &row.question_id, "answer_app_context_seq", raw))
            .transpose()?;
        let answer_app_context: Vec<neha::record::AppContextEntry> = row
            .answer_app_context_json
            .as_deref()
            .map(|text| {
                serde_json::from_str(text).map_err(|error| {
                    invalid(
                        "questions",
                        &row.question_id,
                        format!("answer_app_context_json: {error}"),
                    )
                })
            })
            .transpose()?
            .unwrap_or_default();
        let view = QuestionView {
            question,
            message,
            run,
            chat,
            bot,
            acting,
            step,
            index,
            call: row.call.clone(),
            input,
            decision,
            answer,
            expired,
            closed,
            expires_at,
            seq,
        };
        if !view.pending() && !active_runs.contains(&view.run) {
            return Err(invalid(
                "questions",
                &row.question_id,
                "terminal question for inactive run returned by active_questions query".to_owned(),
            ));
        }
        if let (Some(answer_id), Some(ctx_seq)) = (view.answer, answer_app_context_seq)
            && !answer_app_context.is_empty()
        {
            state
                .run_steer_contexts
                .insert((view.run, answer_id), (ctx_seq, answer_app_context));
        }
        if state.questions.insert(question, view).is_some() {
            return Err(invalid(
                "questions",
                &row.question_id,
                "duplicate question_id".to_owned(),
            ));
        }
    }

    state.roster_seq = roster_watermark;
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
        "automations_paused",
        hydrated.automations_paused,
        replayed.automations_paused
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
    check_eq!("space_limits", hydrated.space_limits, replayed.space_limits);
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
                    view.working_dir.clear();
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
    check_eq!("boards", hydrated.boards, replayed.boards);
    check_eq!(
        "notification_mutes",
        hydrated.notification_mutes,
        replayed.notification_mutes
    );
    check_eq!(
        "approval_exceptions",
        hydrated.approval_exceptions,
        replayed.approval_exceptions
    );
    check_eq!(
        "labs_overrides",
        hydrated.labs_overrides,
        replayed.labs_overrides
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

    let retained_questions: HashMap<Id, QuestionView> = replayed
        .questions
        .iter()
        .filter(|(_, q)| q.pending() || active_runs.contains_key(&q.run))
        .map(|(id, q)| (*id, q.clone()))
        .collect();
    check_eq!("questions", hydrated.questions, retained_questions);
    check_eq!("rules", hydrated.rules, replayed.rules);
    check_eq!("skills", hydrated.skills, replayed.skills);
    check_eq!("mcps", hydrated.mcps, replayed.mcps);
    check_eq!("plugins", hydrated.plugins, replayed.plugins);
    check_eq!("vault", hydrated.vault, replayed.vault);
    check_eq!("automation", hydrated.automation, replayed.automation);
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
        "run_app_access",
        hydrated.run_app_access,
        replayed.run_app_access
    );
    check_eq!(
        "run_app_foreground",
        hydrated.run_app_foreground,
        replayed.run_app_foreground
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projection::{
        ApprovalExceptionRow, LabsOverrideRow, NotificationMuteRow, SpaceSettingsRow, SpaceUserRow,
    };
    use crate::state::{State, apply_event};
    use neha::record::{Author, Event, EventKind, KIND_VERSION, NotificationScope};
    use neha::seq::Seq;
    use neha::time::Timestamp;

    fn event(kind: EventKind, author: Author, data: serde_json::Value, seq: i64) -> Event {
        Event {
            seq: Seq::from_i64(seq).expect("a test sequence fits"),
            kind,
            version: KIND_VERSION,
            at: Timestamp::UNIX_EPOCH,
            author,
            acting: None,
            command: Some(Id::new()),
            data,
        }
    }

    #[test]
    fn legacy_false_notification_mute_rows_are_skipped_and_match_replay() {
        let owner = Id::new();
        let bot = Id::new();
        let mut replayed = State::default();
        for event in [
            event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": false}),
                1,
            ),
            event(
                EventKind::NotificationMuted,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "scope": {"kind": "space"},
                    "muted": true,
                }),
                2,
            ),
            event(
                EventKind::NotificationMuted,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "scope": {"kind": "bot", "bot": bot},
                    "muted": true,
                }),
                3,
            ),
            event(
                EventKind::NotificationMuted,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "scope": {"kind": "space"},
                    "muted": false,
                }),
                4,
            ),
        ] {
            apply_event(
                &mut replayed,
                &mut crate::state::ColdStore::complete(),
                &event,
            )
            .expect("the replay event applies");
        }
        let seq = |value| Seq::from_i64(value).unwrap();
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(4)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            notification_mutes: vec![
                NotificationMuteRow::from_parts(owner, NotificationScope::Bot { bot }, true)
                    .unwrap(),
                // An older Space stored the unmute as a `muted = 0` tombstone.
                NotificationMuteRow::from_parts(owner, NotificationScope::Space, false).unwrap(),
            ],
            ..Default::default()
        };

        let hydrated = hydrate_hot_state(&hot).expect("legacy rows hydrate");

        assert_eq!(hydrated.notification_mutes, replayed.notification_mutes);
        assert_eq!(hydrated.notification_mutes.len(), 1);
        assert!(hydrated.muted(owner, NotificationScope::Bot { bot }));
        assert!(!hydrated.muted(owner, NotificationScope::Space));
        verify_hot_state_parity(&hydrated, &replayed)
            .expect("hydrated Hot state matches full replay");
    }

    #[test]
    fn approval_exception_rows_skip_removed_users_and_match_replay() {
        let owner = Id::new();
        let member = Id::new();
        let mut replayed = State::default();
        for event in [
            event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                1,
            ),
            event(
                EventKind::UserJoined,
                Author::User(member),
                serde_json::json!({"display_name": "Bob", "is_admin": false}),
                2,
            ),
            event(
                EventKind::ApprovalExceptionAdded,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "id": "custom-1",
                    "effect": "allow",
                    "text": "before emailing",
                    "enabled": true,
                    "created_at": 100,
                }),
                3,
            ),
            event(
                EventKind::ApprovalExceptionToggled,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "id": BUILTIN_PAYMENTS_EXCEPTION_ID,
                    "enabled": false,
                }),
                4,
            ),
            event(
                EventKind::ApprovalExceptionAdded,
                Author::User(member),
                serde_json::json!({
                    "user": member,
                    "id": "member-1",
                    "effect": "ask",
                    "text": "ask before deleting",
                    "enabled": true,
                    "created_at": 150,
                }),
                5,
            ),
            event(
                EventKind::UserRemoved,
                Author::User(member),
                serde_json::json!({"user": member, "owner": owner}),
                6,
            ),
        ] {
            apply_event(
                &mut replayed,
                &mut crate::state::ColdStore::complete(),
                &event,
            )
            .expect("the replay event applies");
        }
        let seq = |value| Seq::from_i64(value).unwrap();
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(6)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            approval_exceptions: vec![
                ApprovalExceptionRow {
                    user_id: owner.to_string(),
                    id: "custom-1".to_owned(),
                    effect: "allow".to_owned(),
                    text: "before emailing".to_owned(),
                    enabled: 1,
                    created_at: 100,
                },
                ApprovalExceptionRow {
                    user_id: owner.to_string(),
                    id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
                    effect: "ask".to_owned(),
                    text: String::new(),
                    enabled: 0,
                    created_at: 0,
                },
                // A removed User's exception is an orphan row that hydration
                // skips so the hydrated Hot state matches full replay.
                ApprovalExceptionRow {
                    user_id: member.to_string(),
                    id: "member-1".to_owned(),
                    effect: "ask".to_owned(),
                    text: "ask before deleting".to_owned(),
                    enabled: 1,
                    created_at: 150,
                },
            ],
            ..Default::default()
        };

        let hydrated = hydrate_hot_state(&hot).expect("approval exception rows hydrate");

        assert_eq!(hydrated.approval_exceptions, replayed.approval_exceptions);
        assert!(
            !hydrated
                .approval_exceptions
                .contains_key(&(member, "member-1".to_owned()))
        );
        let effective = hydrated.approval_exceptions_of(owner);
        assert_eq!(effective.len(), 2);
        assert_eq!(effective[0].id, BUILTIN_PAYMENTS_EXCEPTION_ID);
        assert!(!effective[0].enabled);
        assert_eq!(effective[1].id, "custom-1");
        verify_hot_state_parity(&hydrated, &replayed)
            .expect("hydrated Hot state matches full replay");
    }

    #[test]
    fn labs_override_rows_skip_removed_users_keep_retired_keys_and_match_replay() {
        let owner = Id::new();
        let member = Id::new();
        let mut replayed = State::default();
        for event in [
            event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                1,
            ),
            event(
                EventKind::UserJoined,
                Author::User(member),
                serde_json::json!({"display_name": "Bob", "is_admin": false}),
                2,
            ),
            event(
                EventKind::LabsFlagSet,
                Author::User(owner),
                serde_json::json!({
                    "key": "retired_space_lab",
                    "scope": "space",
                    "enabled": true,
                }),
                3,
            ),
            event(
                EventKind::LabsFlagSet,
                Author::User(owner),
                serde_json::json!({
                    "key": "test_user_lab",
                    "scope": "user",
                    "user": owner,
                    "enabled": false,
                }),
                4,
            ),
            event(
                EventKind::LabsFlagSet,
                Author::User(member),
                serde_json::json!({
                    "key": "test_user_lab",
                    "scope": "user",
                    "user": member,
                    "enabled": true,
                }),
                5,
            ),
            event(
                EventKind::UserRemoved,
                Author::User(member),
                serde_json::json!({"user": member, "owner": owner}),
                6,
            ),
        ] {
            apply_event(
                &mut replayed,
                &mut crate::state::ColdStore::complete(),
                &event,
            )
            .expect("the replay event applies");
        }
        let seq = |value| Seq::from_i64(value).unwrap();
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(6)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            labs_overrides: vec![
                LabsOverrideRow {
                    scope: "space".to_owned(),
                    user_id: String::new(),
                    flag_key: "retired_space_lab".to_owned(),
                    enabled: 1,
                    updated_seq: 3,
                },
                LabsOverrideRow {
                    scope: "user".to_owned(),
                    user_id: owner.to_string(),
                    flag_key: "test_user_lab".to_owned(),
                    enabled: 0,
                    updated_seq: 4,
                },
                // Orphan user-scoped override for a removed User must be skipped
                // so hydrated Hot state matches full replay.
                LabsOverrideRow {
                    scope: "user".to_owned(),
                    user_id: member.to_string(),
                    flag_key: "test_user_lab".to_owned(),
                    enabled: 1,
                    updated_seq: 5,
                },
            ],
            ..Default::default()
        };

        let hydrated = hydrate_hot_state(&hot).expect("labs override rows hydrate");

        assert_eq!(hydrated.labs_overrides, replayed.labs_overrides);
        assert_eq!(hydrated.space_lab_override("retired_space_lab"), Some(true));
        assert_eq!(
            hydrated.user_lab_override(owner, "test_user_lab"),
            Some(false)
        );
        assert_eq!(hydrated.user_lab_override(member, "test_user_lab"), None);
        verify_hot_state_parity(&hydrated, &replayed)
            .expect("hydrated Hot state matches full replay");
    }

    #[test]
    fn a_hydrated_model_classifies_speech_as_the_replay_does() {
        let owner = Id::new();
        let provider = Id::new();
        let names = [
            "chat-model",
            "whisper-1",
            "tts-1",
            "custom-voice",
            "sourced-voice",
            "whisper-old",
            "gpt-realtime",
        ];
        let ids: Vec<Id> = names.iter().map(|_| Id::new()).collect();
        let mut replayed = State::default();
        let models: Vec<serde_json::Value> = ids
            .iter()
            .zip(names)
            .enumerate()
            .map(|(index, (id, name))| {
                let mut model = serde_json::json!({
                    "id": id,
                    "name": name,
                    "context_limit": 1000,
                    "max_output": 100,
                    "reads_images": false,
                    "thinks": false,
                    "tools": true,
                    "thinking_levels": [],
                });
                match index {
                    3 => {
                        model["tools"] = serde_json::json!(false);
                        model["overrides"] = serde_json::json!({"speech": "synthesize"});
                    }
                    4 => {
                        model["tools"] = serde_json::json!(false);
                        model["field_sources"] = serde_json::json!({
                            "context_limit": "fallback",
                            "max_output": "fallback",
                            "reads_images": "fallback",
                            "tools": "fallback",
                            "thinking": "fallback",
                            "speech": {"role": "transcribe", "source": "catalog"},
                        });
                    }
                    5 => {
                        // A pre-speech-metadata record: the name made this a
                        // transcriber, yet its old tools override is still true.
                        model["overrides"] = serde_json::json!({"tools": true});
                    }
                    _ => {}
                }
                model
            })
            .collect();
        for event in [
            event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                1,
            ),
            event(
                EventKind::ProviderAdded,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:9/v1",
                    "models": models,
                    "default_model": ids[0],
                }),
                2,
            ),
        ] {
            apply_event(
                &mut replayed,
                &mut crate::state::ColdStore::complete(),
                &event,
            )
            .expect("the replay event applies");
        }
        let seq = |value| Seq::from_i64(value).unwrap();
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(2)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            providers: vec![
                crate::projection::ProviderRow::from_view(&replayed.providers[&provider]).unwrap(),
            ],
            models: ids
                .iter()
                .map(|id| crate::projection::ModelRow::from_view(&replayed.models[id]).unwrap())
                .collect(),
            ..Default::default()
        };

        let hydrated = hydrate_hot_state(&hot).expect("model rows hydrate");

        // Old rows fall back to the name and protocol; newer rows restore an
        // explicit role from overrides or persisted field sources.
        assert_eq!(
            hydrated.models[&ids[0]].speech, None,
            "a chat Model carries no speech role"
        );
        assert_eq!(
            hydrated.models[&ids[1]].speech,
            Some(neha::model::SpeechRole::Transcribe)
        );
        assert_eq!(
            hydrated.models[&ids[2]].speech,
            Some(neha::model::SpeechRole::Synthesize)
        );
        assert_eq!(
            hydrated.models[&ids[3]].speech,
            Some(neha::model::SpeechRole::Synthesize),
            "an override role wins for a non-name Model"
        );
        assert_eq!(
            hydrated.models[&ids[4]].speech,
            Some(neha::model::SpeechRole::Transcribe),
            "a persisted field source restores a non-name role"
        );
        assert_eq!(
            hydrated.models[&ids[5]].speech,
            Some(neha::model::SpeechRole::Transcribe),
            "an old record without speech metadata falls back to the name"
        );
        assert!(
            !hydrated.models[&ids[5]].tools,
            "a derived speech role masks the stale tools override in the projected view"
        );
        assert_eq!(
            hydrated.models[&ids[6]].realtime,
            Some(neha::model::RealtimeDialogKind::OpenAiRealtime),
            "an old record with a realtime name derives the realtime kind"
        );
        assert_eq!(hydrated.models[&ids[6]].speech, None);
        assert!(
            !hydrated.models[&ids[6]].tools,
            "a realtime Model is voice-only in the projected view"
        );
        assert_eq!(
            hydrated.models[&ids[6]].realtime,
            replayed.models[&ids[6]].realtime
        );
        assert_eq!(
            hydrated.models[&ids[6]].speech,
            replayed.models[&ids[6]].speech
        );
        assert_eq!(
            hydrated.models[&ids[6]].tools,
            replayed.models[&ids[6]].tools
        );
        assert_eq!(
            hydrated.models[&ids[5]]
                .overrides
                .as_ref()
                .and_then(|overrides| overrides.tools),
            Some(true)
        );
        verify_hot_state_parity(&hydrated, &replayed)
            .expect("hydrated Hot state matches full replay");
    }

    #[test]
    fn persisted_dice_picture_replays_and_hydrates_with_exact_parity() {
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut replayed = State::default();
        for ev in [
            event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": true}),
                1,
            ),
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/workspace",
                    "name": "Hosted",
                    "sharing": "shared",
                    "space": true,
                }),
                2,
            ),
            event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                    "picture": {
                        "engine": "grokbot",
                        "shape": "cloud",
                        "gaze": "up",
                        "colour": "blue",
                    },
                }),
                3,
            ),
            event(
                EventKind::ChatCreated,
                Author::User(owner),
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                4,
            ),
            // Historical BotUpdated replacing Grokbot with retired Dice: must
            // migrate to Gummy(SeaSalt) rather than decoding to None and
            // leaving Grokbot behind.
            event(
                EventKind::BotUpdated,
                Author::User(owner),
                serde_json::json!({
                    "bot": bot,
                    "picture": {
                        "engine": "dice",
                        "colour": "cyan",
                        "value": 20,
                    },
                }),
                5,
            ),
        ] {
            apply_event(&mut replayed, &mut crate::state::ColdStore::complete(), &ev)
                .expect("historical dice event applies");
        }
        let expected_picture = Some(neha::surface::BotPicture::Gummy {
            material: neha::surface::GummyMaterial::SeaSalt,
        });
        assert_eq!(replayed.bots[&bot].picture, expected_picture);

        // Hydrate a SQL `bots` row whose persisted `picture_json` still holds
        // the raw historical `"dice"` JSON written before the upgrade.
        let seq = |value| Seq::from_i64(value).unwrap();
        let mut bot_row = crate::projection::BotRow::from_view(&replayed.bots[&bot]).unwrap();
        bot_row.picture_json =
            Some("{\"engine\":\"dice\",\"colour\":\"cyan\",\"value\":20}".to_owned());
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(5)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            computers: vec![
                crate::projection::ComputerRow::from_view(&replayed.computers[&computer]).unwrap(),
            ],
            bots: vec![bot_row],
            chats: vec![
                crate::projection::ChatRow::from_view(&replayed.chats[&chat], false).unwrap(),
            ],
            ..Default::default()
        };
        let hydrated = hydrate_hot_state(&hot).expect("legacy dice picture_json hydrates");
        assert_eq!(hydrated.bots[&bot].picture, expected_picture);
        verify_hot_state_parity(&hydrated, &replayed)
            .expect("hydrated legacy dice Bot matches replayed state");

        // ChatListEntry persisted view also decodes historical dice cleanly.
        let entry: crate::state::ChatListEntry = serde_json::from_value(serde_json::json!({
            "id": chat,
            "owner": owner,
            "bot": bot,
            "status": "idle",
            "active_run": null,
            "plan": null,
            "bot_name": "Scout",
            "bot_picture": {"engine": "dice", "colour": "cyan", "value": 20},
            "bot_usable": true,
        }))
        .expect("ChatListEntry decodes legacy dice");
        assert_eq!(entry.bot_picture, expected_picture);
    }

    #[test]
    fn computer_application_policy_hydrates_and_degrades_safely() {
        let owner = Id::new();
        let computer = Id::new();
        let mut replayed = State::default();
        for ev in [
            event(
                EventKind::UserJoined,
                Author::User(owner),
                serde_json::json!({"display_name": "Ada", "is_admin": false}),
                1,
            ),
            event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/laptop",
                    "name": "Laptop",
                    "sharing": "shared",
                }),
                2,
            ),
            event(
                EventKind::ComputerAppGrantSet,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "app_id": "com.example.notes",
                    "app_name": "Notes",
                    "allow_foreground": true,
                }),
                3,
            ),
            event(
                EventKind::ComputerAppForegroundPolicySet,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "require_foreground_consent": false,
                }),
                4,
            ),
        ] {
            apply_event(&mut replayed, &mut crate::state::ColdStore::complete(), &ev)
                .expect("the replay event applies");
        }
        let seq = |value| Seq::from_i64(value).unwrap();
        let row =
            crate::projection::ComputerRow::from_view(&replayed.computers[&computer]).unwrap();
        assert!(row.app_grants_json.is_some());
        assert_eq!(row.require_foreground_consent, Some(0));
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(4)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            computers: vec![row.clone()],
            ..Default::default()
        };
        let hydrated = hydrate_hot_state(&hot).expect("application policy rows hydrate");
        assert_eq!(hydrated.computers[&computer], replayed.computers[&computer]);
        verify_hot_state_parity(&hydrated, &replayed)
            .expect("hydrated application policy matches full replay");

        // A corrupt grant list reads as no grants, and any non-zero integer
        // reads as asking first.
        let mut degraded = row.clone();
        degraded.app_grants_json = Some("not json".to_owned());
        degraded.require_foreground_consent = Some(2);
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(4)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            computers: vec![degraded],
            ..Default::default()
        };
        let hydrated = hydrate_hot_state(&hot).expect("a corrupt grant list falls back empty");
        assert!(hydrated.computers[&computer].app_grants.is_empty());
        assert_eq!(
            hydrated.computers[&computer].require_foreground_consent,
            Some(true)
        );

        // NULL columns are the schema-80 row: no grants and the default
        // foreground policy.
        let mut legacy = row;
        legacy.app_grants_json = None;
        legacy.require_foreground_consent = None;
        let hot = HotProjectionRows {
            space_settings: vec![SpaceSettingsRow::from_state(&replayed, seq(4)).unwrap()],
            space_users: vec![SpaceUserRow::from_view(&replayed.users[&owner], seq(1)).unwrap()],
            computers: vec![legacy],
            ..Default::default()
        };
        let hydrated = hydrate_hot_state(&hot).expect("NULL application policy columns hydrate");
        assert!(hydrated.computers[&computer].app_grants.is_empty());
        assert_eq!(
            hydrated.computers[&computer].require_foreground_consent,
            None
        );
    }
}
