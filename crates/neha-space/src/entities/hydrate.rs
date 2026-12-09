//! Hydrates Hot [`State`] from validated `space_entities` rows.
//!
//! This reconstructs every Hot control-plane and active-run collection without
//! reading event history or CBOR snapshots. Historical collections (`messages`,
//! `files`, `pages`, `group_threads`, `compactions`, `standing_firings`, and
//! terminal `runs`) stay empty and are served from the SQL projection tables.

use std::collections::{BTreeSet, HashMap};

use neha::id::Id;
use neha::record::{PlanEntry, RunReply, RunStatus, SkippedCall};
use neha::seq::Seq;

use crate::projection::StoredEntityRow;
use crate::state::{
    AccessView, ActionView, ApprovalView, BotView, ChatView, ComputerView, GroupView,
    McpServerView, MemoryView, ModelView, PageAcl, PluginView, ProviderView, QuestionView,
    RuleView, RunUsage, RunView, SkillView, StandingWorkView, State, StateCollections as _,
    StepView, TaskView, UserView, VaultRequestView, VaultView,
};

use super::dto::{ENTITY_DTO_VERSION, EntityKindName, EntityPayload, RunAnswerKind};

/// Reconstructs Hot [`State`] from a trusted Space's `space_entities` rows.
///
/// Fails closed if any row has an unknown kind, wrong DTO version, invalid
/// identity/security invariants, missing singleton `space_settings`, terminal
/// `active_run`, or orphaned Run child row.
#[cfg(test)]
pub(crate) fn hydrate_hot_state(rows: &[StoredEntityRow]) -> Result<State, String> {
    hydrate_hot_state_checked(rows, None)
}

/// Validates and reconstructs Hot [`State`] from `space_entities` rows in a
/// single pass.
///
/// When `max_updated_seq` is supplied (the certified `projection_seq` /
/// `last_seq`), any row whose `updated_seq` exceeds it fails validation so the
/// caller rebuilds from seq0 instead of trusting ahead-of-cursor rows.
pub(crate) fn hydrate_hot_state_checked(
    rows: &[StoredEntityRow],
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
    let mut memories: Vec<(u32, MemoryView)> = Vec::new();
    let mut vault: Vec<(u32, VaultView)> = Vec::new();
    let mut standing_admissions: Vec<(u32, (Id, neha::time::Timestamp))> = Vec::new();
    let mut approvals: Vec<(u32, ApprovalView)> = Vec::new();

    // Run child collections assembled after all ActiveRuns are decoded so row
    // order in `space_entities` never matters.
    let mut run_steps: HashMap<Id, Vec<StepView>> = HashMap::new();
    let mut run_actions: HashMap<Id, Vec<(u32, ActionView)>> = HashMap::new();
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
                state.welcome_bot_setting = dto.welcome_bot_setting;
                state.standing_work_paused = dto.standing_work_paused;
                state.allow_personal_providers_setting = dto.allow_personal_providers_setting;
                state.desktop_quotas = dto.desktop_quotas;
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
            EntityPayload::Bot(dto) => {
                let view = BotView::from(dto);
                state.bots.insert(view.id, view);
            }
            EntityPayload::Computer(dto) => {
                let local = dto.kind == "local";
                let sandboxed = (dto.kind == "hosted").then_some(true);
                let view = ComputerView {
                    id: dto.id,
                    owner: dto.owner,
                    kind: dto.kind,
                    online: true,
                    workspace: dto.workspace.unwrap_or_default(),
                    name: dto.name,
                    sharing: dto.sharing,
                    space: dto.space,
                    screen: false,
                    supports_local_viewing: false,
                    supports_local_control: false,
                    screen_viewers: None,
                    app_control: false,
                    permissions: Vec::new(),
                    asleep: false,
                    starting: false,
                    supports_grants: local,
                    supports_full_access: local,
                    supports_cwd: local,
                    path_style: neha::folder::PathStyle::default(),
                    sandboxed,
                };
                state.computers.insert(view.id, view);
            }
            EntityPayload::Chat(dto) => {
                let failed = dto.failed;
                let view = ChatView::from(dto);
                let id = view.id;
                state.chats.insert(id, view);
                if failed {
                    state.chat_runs.entry(id).or_default().failed = true;
                }
            }
            EntityPayload::Group(dto) => {
                let failed = dto.failed;
                let view = GroupView::from(dto);
                let id = view.id;
                state.groups.insert(id, view);
                if failed {
                    state.chat_runs.entry(id).or_default().failed = true;
                }
            }
            EntityPayload::Provider(dto) => {
                let view = ProviderView::from(dto);
                state.providers.insert(view.id, view);
            }
            EntityPayload::Model(dto) => {
                let view = ModelView::from(dto);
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
            EntityPayload::Memory(dto) => {
                let ordinal = dto.ordinal;
                memories.push((ordinal, MemoryView::from(dto)));
            }
            EntityPayload::Board(dto) => {
                let view = crate::state::BoardView::from(dto);
                state.boards.insert(view.board, view);
            }
            EntityPayload::Task(dto) => {
                let view = TaskView::from(dto);
                state.tasks.insert(view.task, view);
            }
            EntityPayload::PageAcl(dto) => {
                state.page_acls.insert(
                    dto.page,
                    PageAcl {
                        owner: dto.owner,
                        access: dto.access,
                        source_chat: dto.source_chat,
                        bot: dto.bot,
                        read_only: dto.read_only,
                    },
                );
            }
            EntityPayload::ActiveRun(dto) => {
                if !matches!(
                    dto.status,
                    RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
                ) {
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
                    once_grant: dto.once_grant,
                    computer: dto.computer,
                    access: dto.access.map(|access| AccessView {
                        full_access: access.full_access,
                        grants: access.grants,
                        cwd_writable: access.cwd_writable,
                    }),
                    steps: Vec::new(),
                    actions: Vec::new(),
                    plan: dto.plan,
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
            EntityPayload::RunStep(dto) => {
                let run = dto.run;
                child_runs.push((row, run));
                run_steps.entry(run).or_default().push(StepView::from(dto));
            }
            EntityPayload::RunAction(dto) => {
                let run = dto.run;
                let ordinal = dto.ordinal;
                let action_id = dto.id;
                let screenshot_generation = dto.screenshot_generation;
                child_runs.push((row, run));
                if let Some(generation) = screenshot_generation {
                    state.screenshot_generations.insert(action_id, generation);
                }
                run_actions
                    .entry(run)
                    .or_default()
                    .push((ordinal, ActionView::from(dto)));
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
            EntityPayload::Approval(dto) => {
                let ordinal = dto.ordinal;
                approvals.push((ordinal, ApprovalView::from(dto.card)));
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
            EntityPayload::VaultRequest(dto) => {
                let view = VaultRequestView::from(dto);
                state.vault_requests.insert(view.request, view);
            }
            EntityPayload::NotificationMute(dto) => {
                state
                    .notification_mutes
                    .insert((dto.user, dto.scope), dto.muted);
            }
            EntityPayload::InFlightMode(dto) => {
                state.in_flight_modes.insert(dto.user, dto.mode);
            }
            EntityPayload::PrimaryBot(dto) => {
                state.primary_bots.insert(dto.user, dto.bot);
            }
            EntityPayload::PrimaryBotInitialized(dto) => {
                state.primary_bot_initialized.insert(dto.user);
            }
            EntityPayload::VaultUse(dto) => {
                state.insert_vault_use((dto.entry, dto.computer));
            }
            EntityPayload::VaultLastUse(dto) => {
                state.insert_vault_last_use(dto.entry, (dto.at, dto.bot));
            }
            EntityPayload::FirstUse(dto) => {
                state
                    .first_use_allowed
                    .insert((dto.bot, dto.user, dto.computer));
            }
            EntityPayload::ScriptRun(dto) => {
                state
                    .script_runs
                    .insert((dto.bot, dto.user, dto.skill, dto.script));
            }
            EntityPayload::McpCall(dto) => {
                state
                    .mcp_calls
                    .insert((dto.bot, dto.user, dto.server, dto.tool));
            }
            EntityPayload::ScreenRun(dto) => {
                state.screen_runs.insert(dto.run);
            }
            EntityPayload::AppControlRun(dto) => {
                state.app_control_runs.insert(dto.run);
            }
            EntityPayload::OwnerComputer(dto) => {
                state
                    .owner_computer_allowed
                    .insert((dto.owner, dto.computer));
            }
            EntityPayload::LocalRun(dto) => {
                state.local_runs.insert(dto.run);
            }
            EntityPayload::RunDeniedCalls(dto) => {
                state.run_denied_calls.insert(dto.run, dto.calls);
            }
            EntityPayload::ScreenGeneration(dto) => {
                *state.screen_generation_entry_or_default((dto.computer, dto.bot)) = dto.generation;
            }
            EntityPayload::ScreenMove(dto) => {
                state.insert_screen_moved_from(dto.bot, dto.from_computer);
            }
            EntityPayload::StandingAdmission(dto) => {
                standing_admissions.push((dto.ordinal, (dto.run, dto.admitted_at)));
            }
            EntityPayload::StandingWork(dto) => {
                let view = StandingWorkView::from(dto);
                state.standing_work.insert(view.work, view);
            }
        }
    }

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

    memories.sort_by_key(|(ordinal, _)| *ordinal);
    state.memories = memories.into_iter().map(|(_, v)| v).collect();

    vault.sort_by_key(|(ordinal, _)| *ordinal);
    state.vault = vault.into_iter().map(|(_, v)| v).collect();

    standing_admissions.sort_by_key(|(ordinal, _)| *ordinal);
    state.standing_admissions = standing_admissions.into_iter().map(|(_, v)| v).collect();

    approvals.sort_by_key(|(ordinal, approval)| (approval.seq, *ordinal));
    state.approvals = approvals.into_iter().map(|(_, v)| v).collect();

    for (run_id, mut steps) in run_steps {
        steps.sort_by_key(|step| step.index);
        if let Some(run) = state.runs.get_mut(&run_id) {
            run.steps = steps;
        }
    }
    for (run_id, mut actions) in run_actions {
        actions.sort_by_key(|(ordinal, _)| *ordinal);
        if let Some(run) = state.runs.get_mut(&run_id) {
            run.actions = actions.into_iter().map(|(_, a)| a).collect();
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

    state.roster_seq = roster_watermark;
    Ok(state)
}

/// Fails closed unless entities-hydrated Hot control & active-run state matches
/// the full event-replayed `State` on every Hot field.
#[cfg(test)]
pub(crate) fn verify_hot_state_parity(hydrated: &State, replayed: &State) -> Result<(), String> {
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
    let normalize_computers = |computers: &HashMap<Id, ComputerView>| {
        computers
            .iter()
            .map(|(id, view)| {
                let mut view = view.clone();
                if view.kind != "local" {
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
    check_eq!("tasks", hydrated.tasks, replayed.tasks);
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
    check_eq!("primary_bots", hydrated.primary_bots, replayed.primary_bots);
    check_eq!(
        "primary_bot_initialized",
        hydrated.primary_bot_initialized,
        replayed.primary_bot_initialized
    );
    check_eq!("page_acls", hydrated.page_acls, replayed.page_acls);

    // Non-empty / failed ChatRuns entries must match across live Chats and Groups.
    let active_chat_runs = |state: &State| {
        state
            .chat_runs
            .iter()
            .filter(|(id, runs)| {
                (state.chats.contains_key(id) || state.groups.contains_key(id))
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
        .filter(|(_, run)| {
            matches!(
                run.status,
                RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
            )
        })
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

    let retained_approvals: Vec<ApprovalView> = replayed
        .approvals
        .iter()
        .filter(|approval| {
            approval.decided.is_none() && !approval.expired
                || active_runs.contains_key(&approval.run)
        })
        .cloned()
        .collect();
    check_eq!("approvals", hydrated.approvals, retained_approvals);

    let retained_questions: HashMap<Id, QuestionView> = replayed
        .questions
        .iter()
        .filter(|(_, q)| q.pending() || active_runs.contains_key(&q.run))
        .map(|(id, q)| (*id, q.clone()))
        .collect();
    check_eq!("questions", hydrated.questions, retained_questions);
    check_eq!(
        "vault_requests",
        hydrated.vault_requests,
        replayed.vault_requests
    );

    check_eq!("rules", hydrated.rules, replayed.rules);
    check_eq!("skills", hydrated.skills, replayed.skills);
    check_eq!("mcps", hydrated.mcps, replayed.mcps);
    check_eq!("plugins", hydrated.plugins, replayed.plugins);
    check_eq!("memories", hydrated.memories, replayed.memories);
    check_eq!("vault", hydrated.vault, replayed.vault);
    check_eq!(
        "standing_work",
        hydrated.standing_work,
        replayed.standing_work
    );
    check_eq!(
        "standing_admissions",
        hydrated.standing_admissions,
        replayed.standing_admissions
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
    check_eq!("script_runs", hydrated.script_runs, replayed.script_runs);
    check_eq!("mcp_calls", hydrated.mcp_calls, replayed.mcp_calls);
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
        hydrated
            .local_runs
            .iter()
            .copied()
            .filter(|run| active_runs.contains_key(run))
            .collect::<std::collections::HashSet<_>>(),
        replayed
            .local_runs
            .iter()
            .copied()
            .filter(|run| active_runs.contains_key(run))
            .collect::<std::collections::HashSet<_>>()
    );
    check_eq!(
        "run_denied_calls",
        hydrated
            .run_denied_calls
            .iter()
            .filter(|(run, _)| active_runs.contains_key(run))
            .map(|(run, calls)| (*run, calls.clone()))
            .collect::<HashMap<_, _>>(),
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
