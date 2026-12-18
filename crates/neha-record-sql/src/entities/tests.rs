use neha::id::Id;
use neha::record::{
    ActionStatus, ApprovalReason, Author, BotAccess, ComputerSharing, Event, EventKind,
    KIND_VERSION, McpScope, RunOrigin, RunReply, RunStatus, RunWaitReason, SkippedCall,
    SshAuthKind, SshComputerConfig, StandingSchedule, StandingTrigger,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind};
use serde_json::{Value, json};
use sqlx::{Connection as _, Row};

use crate::projection::{HotProjectionRows, RunScope};
use crate::store::Projection as _;
use neha_record::commit::CommitPlan;
use neha_record::state::WakeupState;
use neha_record::state::{
    AccessView, ActionView, ApprovalView, BotView, ChatStatus, ComputerView, GroupView,
    McpServerView, OverlayState, ReadSet, RuleView, RunView, StandingWorkView, State, StateAccess,
    StateCollections, StepView, TaskView, UserView, required,
};

use super::dto::*;
use super::{EntityChange, EntityKindName, EntityMaterializer, EntityMutation};

fn seq(value: i64) -> Seq {
    Seq::from_i64(value).unwrap()
}

fn run_mut<'a>(overlay: &'a mut OverlayState<'_>, id: Id) -> &'a mut RunView {
    required(overlay.run_mut(&id), "test run").unwrap()
}

fn user(id: Id) -> UserView {
    UserView {
        id,
        display_name: "Ada".to_owned(),
        role: neha::role::Role::Member,
        authenticator: true,
    }
}

fn rule(id: Id, bot: Id, user: Id) -> RuleView {
    RuleView {
        rule: id,
        bot,
        user,
        effect: neha::record::RuleEffect::Allow,
        tool: "shell".to_owned(),
        command_prefix: Some("ls".to_owned()),
        path_prefix: None,
        server: None,
        skill: None,
        script: None,
        screen: false,
        app_computer: None,
        seq: seq(1),
        computer: None,
    }
}

fn mcp(id: Id) -> McpServerView {
    McpServerView {
        server: id,
        name: "files".to_owned(),
        url: Some("https://example.com/mcp".to_owned()),
        command: None,
        args: Vec::new(),
        env: Default::default(),
        cwd: None,
        data_cwd: false,
        scope: McpScope::Space,
        user: None,
        by: Id::new(),
        plugin: None,
        headers: Default::default(),
        oauth_client: None,
        auth_required: false,
        seq: seq(1),
    }
}

fn skill(id: Id, name: &str) -> neha_record::state::SkillView {
    neha_record::state::SkillView {
        id,
        library: neha::record::SkillLibrary::Space,
        bot: None,
        name: name.to_owned(),
        description: "description".to_owned(),
        body: "body".to_owned(),
        scripts: Vec::new(),
        references: Vec::new(),
        assets: Vec::new(),
        by: Id::new(),
        plugin: None,
        seq: seq(1),
    }
}

fn run(id: Id) -> RunView {
    RunView {
        cwd_configured: false,
        id,
        chat: Id::new(),
        bot: Id::new(),
        acting: Id::new(),
        command: Id::new(),
        settles_command: true,
        allow_silent: true,
        origin: RunOrigin::User,
        standing_work: Some(Id::new()),
        quiet: true,
        standing_command: Some("pwd".to_owned()),
        standing_interval: Some(900),
        standing_generation: Some(3),
        standing_scheduled_at: Some(Timestamp::UNIX_EPOCH),
        standing_manual: true,
        standing_instruction: Some("inspect".to_owned()),
        session_time_zone: Some("UTC".to_owned()),
        budget_deadline: Some(Timestamp::UNIX_EPOCH),
        message: Id::new(),
        thread_id: None,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        result: None,
        delivered: false,
        tainted: None,
        external_taint: None,
        seq: seq(1),
        started: Some(seq(2)),
        started_at: Some(Timestamp::UNIX_EPOCH),
        finished_at: None,
        status: RunStatus::Queued,
        reply: None,
        usage: None,
        usage_seq: seq(3),
        error: None,
        approval: None,
        vault_request: None,
        question: None,
        cwd: Some("/tmp/work".to_owned()),
        cwd_writable: true,
        once_grant: None,
        once_read_grant: None,
        computer: Some(Id::new()),
        access: Some(AccessView {
            read_grants: Vec::new(),
            full_access: true,
            grants: vec!["/tmp".to_owned()],
            cwd_writable: true,
            computers: Vec::new(),
        }),
        steps: vec![StepView {
            index: 1,
            usage: None,
            tool_calls: 1,
            skipped: vec![SkippedCall {
                call: "call-1".to_owned(),
                text: "skipped".to_owned(),
                index: Some(0),
            }],
        }],
        actions: vec![ActionView {
            id: Id::new(),
            step: 1,
            tool: "shell".to_owned(),
            arguments: json!({"command":"pwd"}),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: ActionStatus::Succeeded,
            output: "/tmp".to_owned(),
            shell: Some(Box::new(neha::record::ShellOutput {
                exit_code: Some(0),
                stdout_sha256: "abc".to_owned(),
                stdout: "/tmp".to_owned(),
                stdout_truncated: false,
                stdout_complete: true,
            })),
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            computer: None,
        }],
        plan: Vec::new(),
        waiting: Some(neha_record::state::RunWaitView {
            reason: RunWaitReason::Takeover,
            text: Some("screen".to_owned()),
            answer: None,
            request: Some(Id::new()),
            computer: None,
        }),
    }
}

fn approval(id: Id, run: Id) -> ApprovalView {
    ApprovalView {
        approval: id,
        run,
        bot: Id::new(),
        computer: Id::new(),
        transfer_from: None,
        chat: Id::new(),
        thread: None,
        acting: Id::new(),
        action: Id::new(),
        index: 0,
        step: 1,
        call: "call-1".to_owned(),
        tool: "shell".to_owned(),
        arguments: json!({"command":"pwd"}),
        summary: "run pwd".to_owned(),
        reason: ApprovalReason::Rule,
        ambiguous: false,
        rule: None,
        lasting_scope: None,
        lasting_scope_display: None,
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        grant_folder: None,
        read_grant_folder: None,
        cwd: None,
        path_style: None,
        ssh_settings: None,
        transfer_from_settings: None,
        ssh_host_key_fingerprint: None,
        cautions: Vec::new(),
        decided: None,
        expires_at: None,
        review_reason: None,
        expired: false,
        handoff: true,
        seq: seq(1),
        subagent_title: None,
    }
}

fn standing(id: Id) -> StandingWorkView {
    StandingWorkView {
        work: id,
        bot: Id::new(),
        conversation: Id::new(),
        creator: Id::new(),
        name: "watch".to_owned(),
        trigger: StandingTrigger::Schedule(StandingSchedule {
            at: None,
            every_seconds: Some(900),
            daily: None,
            weekly: None,
            monthly: None,
        }),
        prompt: "check".to_owned(),
        prompt_author: Some(Id::new()),
        time_zone: "UTC".to_owned(),
        paused: false,
        done: false,
        next_due: None,
        failures: 2,
        seq: seq(1),
        trigger_generation: 4,
        last_failed_run: Some(Id::new()),
        fingerprint: Some("fingerprint".to_owned()),
        can_manage: None,
    }
}

fn dual_write_config() -> crate::entities::DualWriteOptions {
    crate::entities::DualWriteOptions {
        large_collections: false,
        core_entities: false,
        config_entities: true,
    }
}

fn find<'a>(mutations: &'a [EntityMutation], kind: EntityKindName, id: &str) -> &'a EntityMutation {
    mutations
        .iter()
        .find(|mutation| mutation.kind == kind && mutation.entity_id == id)
        .unwrap_or_else(|| panic!("missing {kind:?} {id}"))
}

#[test]
fn entity_dto_preserves_all_24_wire_skips_and_rejects_bad_identity() {
    let run = run(Id::new());
    let step = StepDto {
        run: run.id,
        index: 1,
        usage: None,
        tool_calls: 1,
        skipped: run.steps[0].skipped.clone(),
    };
    let action = ActionDto {
        run: run.id,
        screenshot_generation: Some(9),
        ..ActionDto::from(&run.actions[0])
    };
    let active = ActiveRunDto::from(&run);
    let approval_card = ApprovalCardDto::from(&approval(Id::new(), run.id));
    let work = StandingWorkDto::from(&standing(Id::new()));
    let entity_cases = [
        (
            EntityKindName::ActiveRun,
            run.id.to_string(),
            EntityPayload::ActiveRun(Box::new(active)),
        ),
        (
            EntityKindName::StandingWork,
            work.work.to_string(),
            EntityPayload::StandingWork(work),
        ),
    ];
    let mut checked = 0;
    for (kind, id, payload) in &entity_cases {
        let encoded = payload.encode(id).unwrap();
        assert_eq!(
            EntityPayload::decode(*kind, id, 1, &encoded).unwrap(),
            *payload
        );
    }
    let step_wire = serde_json::to_value(&run.steps[0]).unwrap();
    let step_dto = serde_json::to_value(&step).unwrap();
    assert!(step_wire.get("skipped").is_none());
    assert!(step_dto.get("skipped").is_some());
    checked += 1;
    let action_wire = serde_json::to_value(&run.actions[0]).unwrap();
    let action_dto = serde_json::to_value(&action).unwrap();
    for field in ["finished", "shell"] {
        assert!(action_wire.get(field).is_none());
        assert!(action_dto.get(field).is_some());
        checked += 1;
    }
    let run_wire = serde_json::to_value(&run).unwrap();
    let run_entity = serde_json::to_value(&entity_cases[0].2).unwrap();
    assert!(run_entity.get("steps").is_none());
    assert!(run_entity.get("actions").is_none());
    for field in [
        "settles_command",
        "allow_silent",
        "standing_work",
        "standing_command",
        "standing_interval",
        "standing_generation",
        "standing_scheduled_at",
        "standing_manual",
        "standing_instruction",
        "session_time_zone",
        "budget_deadline",
        "started",
        "started_at",
        "cwd_writable",
        "computer",
        "access",
        "subagent_parent",
    ] {
        assert!(
            run_wire.get(field).is_none(),
            "{field} leaked into wire JSON"
        );
        assert!(
            run_entity.get(field).is_some(),
            "{field} missing from entity JSON"
        );
        checked += 1;
    }
    let approval_wire = serde_json::to_value(approval(Id::new(), run.id)).unwrap();
    let approval_dto = serde_json::to_value(&approval_card).unwrap();
    assert!(approval_wire.get("handoff").is_none());
    assert!(approval_dto.get("handoff").is_some());
    checked += 1;
    let work_wire = serde_json::to_value(standing(Id::new())).unwrap();
    let work_entity = serde_json::to_value(&entity_cases[1].2).unwrap();
    for field in ["trigger_generation", "last_failed_run", "fingerprint"] {
        assert!(work_wire.get(field).is_none());
        assert!(work_entity.get(field).is_some());
        checked += 1;
    }
    assert_eq!(checked, 24);

    let id = Id::new();
    let payload = EntityPayload::User(UserDto::from(&user(id)));
    assert!(payload.encode(&Id::new().to_string()).is_err());
    let encoded = payload.encode(&id.to_string()).unwrap();
    assert!(EntityPayload::decode(EntityKindName::User, &id.to_string(), 2, &encoded).is_err());
}

#[test]
fn an_approval_card_keeps_its_pinned_host_key_fingerprint() {
    let mut view = approval(Id::new(), Id::new());
    view.ssh_host_key_fingerprint =
        Some("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned());
    let card = ApprovalCardDto::from(&view);
    let encoded = serde_json::to_value(&card).unwrap();
    assert_eq!(
        encoded["ssh_host_key_fingerprint"],
        "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    );
    let decoded: ApprovalCardDto = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(ApprovalView::from(decoded), view);

    // A card row written before the pin existed decodes with none.
    let mut legacy = encoded;
    legacy
        .as_object_mut()
        .unwrap()
        .remove("ssh_host_key_fingerprint");
    let old: ApprovalCardDto = serde_json::from_value(legacy).unwrap();
    assert_eq!(old.ssh_host_key_fingerprint, None);
    assert_eq!(ApprovalView::from(old).ssh_host_key_fingerprint, None);
}

#[test]
fn an_ssh_computer_keeps_its_settings_through_materialization_and_hydration() {
    let id = Id::new();
    let owner = Id::new();
    let config = SshComputerConfig {
        host: "build.example.com".to_owned(),
        port: 2222,
        username: "ada".to_owned(),
        host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
        auth_kind: SshAuthKind::Password,
        read_only: true,
    };
    let mut replayed = State::default();
    replayed
        .apply(&Event {
            seq: seq(1),
            kind: EventKind::ComputerCreated,
            version: KIND_VERSION,
            at: Timestamp::UNIX_EPOCH,
            author: Author::User(owner),
            acting: None,
            command: Some(Id::new()),
            data: json!({
                "computer": id,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
                "name": "Build",
                "sharing": "shared",
                "ssh": config,
            }),
        })
        .unwrap();

    let row = crate::projection::ComputerRow::from_view(&replayed.computers[&id]).unwrap();
    let settings_row = crate::projection::SpaceSettingsRow::from_dto(
        &SpaceSettingsDto {
            singleton: (),
            default_thinking: None,
            review_model: None,
            welcome_bot_setting: None,
            standing_work_paused: false,
            allow_personal_providers_setting: None,
            desktop_quotas: None,
            used_bot_workspace_dirs: Vec::new(),
            user_order: Vec::new(),
            computer_order: vec![id],
            group_order: Vec::new(),
        },
        Seq::ZERO,
    )
    .unwrap();
    let hydrated = super::hydrate_hot_state(
        &[],
        &HotProjectionRows {
            computers: vec![row],
            space_settings: vec![settings_row],
            ..HotProjectionRows::default()
        },
    )
    .unwrap();

    let view = &hydrated.computers[&id];
    assert_eq!(view.ssh.as_ref(), Some(&config));
    assert_eq!(view.workspace, "/srv");
    assert_eq!(view.sandboxed, Some(false));
    assert!(view.supports_cwd);
    assert!(!view.supports_grants);
    assert!(!view.supports_full_access);
    assert_eq!(view, &replayed.computers[&id]);
}

#[test]
fn a_space_review_model_survives_materialization_and_hydration() {
    let model = Id::new();
    let mut state = State::default();
    state.review_model = Some(model);
    let initial = EntityMaterializer::initial_settings(&state).unwrap();
    let EntityChange::Upsert { data_json, .. } = &initial.change else {
        panic!("the singleton settings row must upsert");
    };
    assert_eq!(
        serde_json::from_str::<Value>(data_json).unwrap()["review_model"],
        json!(model)
    );

    // A reducer touch updates the singleton at the event sequence.
    let base = State::default();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(7));
    overlay.set_review_model(Some(model));
    overlay.commit_event();
    let mutations = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &[],
        dual_write_config(),
    )
    .unwrap();
    let saved = find(&mutations, EntityKindName::SpaceSettings, "singleton");
    let EntityChange::Upsert {
        data_json,
        updated_seq,
    } = &saved.change
    else {
        panic!("the touched singleton must upsert");
    };
    assert_eq!(*updated_seq, seq(7));
    let EntityPayload::SpaceSettings(dto) = EntityPayload::decode(
        EntityKindName::SpaceSettings,
        "singleton",
        saved.dto_version,
        data_json,
    )
    .unwrap() else {
        panic!("a Space settings payload");
    };
    assert_eq!(dto.review_model, Some(model));

    // Hydration restores the choice that replay projects.
    let settings_row = crate::projection::SpaceSettingsRow::from_dto(&dto, seq(7)).unwrap();
    let hydrated = super::hydrate_hot_state(
        &[],
        &HotProjectionRows {
            space_settings: vec![settings_row],
            ..HotProjectionRows::default()
        },
    )
    .unwrap();
    assert_eq!(hydrated.review_model, Some(model));
    assert_eq!(
        super::verify_hot_state_parity(&hydrated, &state),
        Ok(()),
        "hydration and replay agree on the review Model"
    );
}

#[test]
fn a_local_execution_policy_survives_hydration() {
    let (owner, id) = (Id::new(), Id::new());
    let dto: ComputerDto = serde_json::from_value(json!({
        "entity": "computer",
        "id": id,
        "owner": owner,
        "kind": "local",
        "workspace": "/home/ada/Neha",
        "name": "Laptop",
        "execution_policy": "ask_every",
    }))
    .unwrap();
    let state = super::hydrate_hot_state(
        &[],
        &HotProjectionRows {
            computers: vec![crate::projection::ComputerRow::from_dto(&dto).unwrap()],
            space_settings: vec![
                crate::projection::SpaceSettingsRow::from_state(&State::default(), seq(1)).unwrap(),
            ],
            ..HotProjectionRows::default()
        },
    )
    .unwrap();
    assert_eq!(
        state.computers[&id].execution_policy,
        Some(neha::record::LocalExecutionPolicy::AskEvery)
    );
    // A computer written before the policy existed keeps no explicit choice.
    let old = serde_json::from_value::<ComputerDto>(json!({
        "entity": "computer",
        "id": Id::new(),
        "owner": owner,
        "kind": "local",
    }))
    .unwrap();
    assert_eq!(old.execution_policy, None);
}

#[test]
fn board_grants_and_archive_survive_hydration_while_legacy_boards_stay_attached() {
    let (owner, board, legacy) = (Id::new(), Id::new(), Id::new());
    let data = json!({
        "entity": "board",
        "board": board, "owner": owner, "name": "Launch", "claimants": [], "tags": [],
        "created": Timestamp::UNIX_EPOCH, "standalone": true, "archived": true,
        "members": [{"member": {"kind": "user", "id": Id::new()}, "role": "post"}],
        "everyone": "read", "canvas": null, "deleted_bots": [], "failed": false,
        "description": null,
    });
    let board_dto: BoardDto = serde_json::from_value(data.clone()).unwrap();
    let board_view = neha_record::state::BoardView::from(board_dto);
    let legacy_dto: BoardDto = serde_json::from_value(json!({
        "entity": "board",
        "board": legacy, "owner": owner, "name": "Old", "claimants": [], "tags": [],
        "created": Timestamp::UNIX_EPOCH,
    }))
    .unwrap();
    let legacy_view = neha_record::state::BoardView::from(legacy_dto);
    let state = super::hydrate_hot_state(
        &[],
        &HotProjectionRows {
            boards: vec![
                crate::projection::BoardRow::from_view(&board_view, false).unwrap(),
                crate::projection::BoardRow::from_view(&legacy_view, false).unwrap(),
            ],
            board_grants: board_view
                .members
                .iter()
                .enumerate()
                .map(|(ordinal, grant)| {
                    crate::projection::BoardGrantRow::from_view(board, grant, ordinal).unwrap()
                })
                .collect(),
            space_settings: vec![
                crate::projection::SpaceSettingsRow::from_state(&State::default(), seq(1)).unwrap(),
            ],
            ..HotProjectionRows::default()
        },
    )
    .unwrap();
    let old = &state.boards[&legacy];
    assert!(!old.standalone && !old.archived);
    assert!(old.members.is_empty() && old.everyone.is_none());
    assert!(old.canvas.is_none());
    assert_eq!(old.canvas_present, None);
    assert!(state.boards[&board].canvas.is_none());

    let base = State::default();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(2));
    overlay.insert_board(board, state.boards[&board].clone());
    overlay.commit_event();
    // Dual-write mode (pre-contract PG) still persists Board rows in `space_entities`.
    let mutations = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &[],
        crate::entities::DualWriteOptions {
            large_collections: false,
            core_entities: true,
            config_entities: false,
        },
    )
    .unwrap();
    let saved = find(&mutations, EntityKindName::Board, &board.to_string());
    let EntityChange::Upsert { data_json, .. } = &saved.change else {
        panic!("the Board must be persisted");
    };
    assert_eq!(serde_json::from_str::<Value>(data_json).unwrap(), data);
}

#[test]
fn subagent_run_and_consumed_delivery_state_round_trip_through_materialization() {
    let mut run = run(Id::new());
    run.origin = RunOrigin::Subagent;
    run.subagent = Some(Id::new());
    run.subagent_title = Some("Research".to_owned());
    run.subagent_parent = Some(Id::new());
    run.input = Some("Find the answer".to_owned());
    run.result = Some("The answer".to_owned());
    run.delivered = true;
    run.cwd = Some("/home/ada/project".to_owned());
    run.cwd_writable = false;
    run.cwd_configured = true;
    let delivery = Id::new();
    let reply = RunReply {
        run: run.id,
        step: 1,
        consumed_steers: Vec::new(),
        content: Some("done".to_owned()),
        calls: Vec::new(),
        usage: None,
        decision: None,
        consumed_deliveries: vec![delivery],
    };
    let base = State::default();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(10));
    overlay.insert_run(run.id, run.clone());
    overlay.reply_entry(run.id).push(reply);
    overlay.commit_event();
    let mutations = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &[],
        dual_write_config(),
    )
    .unwrap();

    let active = find(&mutations, EntityKindName::ActiveRun, &run.id.to_string());
    let EntityChange::Upsert { data_json, .. } = &active.change else {
        panic!("active run must upsert");
    };
    let EntityPayload::ActiveRun(decoded) = EntityPayload::decode(
        EntityKindName::ActiveRun,
        &run.id.to_string(),
        active.dto_version,
        data_json,
    )
    .unwrap() else {
        panic!("wrong active payload");
    };
    assert_eq!(decoded.subagent, run.subagent);
    assert_eq!(decoded.subagent_title, run.subagent_title);
    assert_eq!(decoded.subagent_parent, run.subagent_parent);
    assert_eq!(decoded.input, run.input);
    assert_eq!(decoded.result, run.result);
    assert!(decoded.delivered);
    assert_eq!(decoded.cwd.as_deref(), Some("/home/ada/project"));
    assert!(decoded.cwd_configured);

    let id = tuple_json(&[json!(run.id), json!(0)]);
    let row = find(&mutations, EntityKindName::RunReply, &id);
    let EntityChange::Upsert { data_json, .. } = &row.change else {
        panic!("run reply must upsert");
    };
    let EntityPayload::RunReply(decoded) =
        EntityPayload::decode(EntityKindName::RunReply, &id, row.dto_version, data_json).unwrap()
    else {
        panic!("wrong reply payload");
    };
    assert_eq!(decoded.reply.consumed_deliveries, vec![delivery]);
}

#[test]
fn dto_defaults_tuple_keys_and_ephemeral_exclusions_are_explicit() {
    let id = Id::new();
    let model: ModelDto = serde_json::from_value(json!({"id": id, "provider": Id::new()})).unwrap();
    assert!(model.tools);
    let bot: BotDto = serde_json::from_value(json!({"id": id})).unwrap();
    assert_eq!(bot.created, Timestamp::UNIX_EPOCH);
    assert_eq!(bot.access, BotAccess::OwnerOnly);
    assert_eq!(bot.workspace_dir, None);
    assert_eq!(ENTITY_DTO_VERSION, 1);
    let default_computer: ComputerDto = serde_json::from_value(json!({"id": id})).unwrap();
    assert_eq!(default_computer.workspace, None);
    assert_eq!(
        serde_json::from_value::<BotDto>(json!({"id": id, "working_dir": "/home/ada/legacy"}))
            .unwrap()
            .workspace_dir,
        None,
        "a stored row from before the rename still decodes"
    );
    assert_eq!(
        serde_json::from_value::<ComputerDto>(
            json!({"id": id, "default_working_dir": "/home/ada/legacy"})
        )
        .unwrap()
        .workspace,
        None,
        "a stored row from before the retirement still decodes"
    );
    let active: ActiveRunDto = serde_json::from_value(json!({"id": id})).unwrap();
    assert_eq!(active.usage_seq, Seq::ZERO);
    assert_eq!(active.status, RunStatus::Queued);
    assert!(!active.cwd_configured);

    let computer = ComputerView {
        id,
        owner: Id::new(),
        kind: "hosted".to_owned(),
        online: true,
        workspace: "/deployment/specific".to_owned(),
        name: "hosted".to_owned(),
        sharing: ComputerSharing::Exclusive,
        space: false,
        screen_geometry: None,
        paired: None,
        screen: true,
        supports_local_viewing: true,
        supports_local_control: true,
        screen_viewers: Some(2),
        app_control: true,
        permissions: Vec::new(),
        mcp_servers: None,
        mcp_error: None,
        asleep: false,
        starting: false,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        execution_policy: None,
        path_style: neha::folder::PathStyle::Posix,
        sandboxed: Some(false),
        granted_bots: Vec::new(),
        home_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
    };
    let payload = EntityPayload::Computer(ComputerDto::from(&computer));
    let encoded = payload.encode(&id.to_string()).unwrap();
    let value: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(value["workspace"], Value::Null);
    for field in [
        "online",
        "screen",
        "permissions",
        "screen_viewers",
        "app_control",
        "asleep",
        "starting",
        "supports_local_viewing",
        "supports_local_control",
        "supports_grants",
        "supports_full_access",
        "supports_cwd",
        "path_style",
        "sandboxed",
    ] {
        assert!(value.get(field).is_none(), "{field} must not be persisted");
    }
    let bot = BotView {
        workspace_dir: None,
        description: None,
        id,
        owner: Id::new(),
        access: BotAccess::OwnerOnly,
        manage_bots: false,
        name: "bot".to_owned(),
        instructions: None,
        computer: Id::new(),
        chat: Id::new(),
        created: Timestamp::UNIX_EPOCH,
        full_access: false,
        grants: Vec::new(),
        read_grants: Vec::new(),
        thinking: None,
        model: None,
        model_name: None,
        skills: Vec::new(),
        mcps: Vec::new(),
        picture: None,
        response_mode: neha::surface::BotResponseMode::Mentions,
        usage: Default::default(),
        computer_access: Default::default(),
        granted_computers: Vec::new(),
    };
    let encoded = EntityPayload::Bot(BotDto::from(&bot))
        .encode(&id.to_string())
        .unwrap();
    assert!(!encoded.contains("\"usage\""));

    let steer = RunSteerDto {
        run: Id::new(),
        ordinal: 2,
        message: Id::new(),
        message_seq: None,
        app_context: Vec::new(),
    };
    let tuple = tuple_json(&[json!(steer.run), json!(2)]);
    let encoded = EntityPayload::RunSteer(steer.clone())
        .encode(&tuple)
        .unwrap();
    assert_eq!(
        EntityPayload::decode(EntityKindName::RunSteer, &tuple, 1, &encoded).unwrap(),
        EntityPayload::RunSteer(steer.clone())
    );
    let wrong = tuple_json(&[json!(steer.run), json!(3)]);
    assert!(EntityPayload::decode(EntityKindName::RunSteer, &wrong, 1, &encoded).is_err());

    let mut names = EntityKindName::ALL
        .into_iter()
        .map(|kind| kind.as_str())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), EntityKindName::ALL.len());
    for kind in EntityKindName::ALL {
        assert_eq!(EntityKindName::parse(kind.as_str()), Some(kind));
    }
}

#[test]
fn missing_security_fields_fail_closed_instead_of_widening_access() {
    let id = Id::new();
    let bot = Id::new();
    for (kind, json) in [
        (
            EntityKindName::VaultEntry,
            json!({"entity":"vault_entry","entry":id}),
        ),
        (
            EntityKindName::McpServer,
            json!({"entity":"mcp_server","server":id}),
        ),
        (EntityKindName::Skill, json!({"entity":"skill","id":id})),
    ] {
        assert!(
            EntityPayload::decode(kind, &id.to_string(), 1, &json.to_string()).is_err(),
            "{kind:?} accepted a missing security field"
        );
    }

    for (kind, json) in [
        (
            EntityKindName::McpServer,
            json!({"entity":"mcp_server","server":id,"scope":"space","user":bot}),
        ),
        (
            EntityKindName::Skill,
            json!({"entity":"skill","id":id,"library":"space","bot":bot}),
        ),
    ] {
        assert!(
            EntityPayload::decode(kind, &id.to_string(), 1, &json.to_string()).is_err(),
            "{kind:?} accepted contradictory security fields"
        );
    }

    for (kind, json) in [
        (
            EntityKindName::VaultEntry,
            json!({"entity":"vault_entry","entry":id,"bots":{"chosen":[bot]}}),
        ),
        (
            EntityKindName::VaultEntry,
            json!({"entity":"vault_entry","entry":id,"bots":{"chosen":[]}}),
        ),
        (
            EntityKindName::McpServer,
            json!({"entity":"mcp_server","server":id,"scope":"user","user":bot}),
        ),
        (
            EntityKindName::Skill,
            json!({"entity":"skill","id":id,"library":"bot","bot":bot}),
        ),
    ] {
        assert!(
            EntityPayload::decode(kind, &id.to_string(), 1, &json.to_string()).is_ok(),
            "{kind:?} rejected an explicit narrow security shape"
        );
    }
}

#[test]
fn every_entity_kind_round_trips_with_defaults_and_checks_its_identity() {
    macro_rules! roundtrip {
        ($variant:ident, $dto:ty, $value:expr, $id:expr) => {{
            let dto: $dto = serde_json::from_value($value).unwrap();
            let payload = EntityPayload::$variant(dto);
            let encoded = payload.encode($id).unwrap();
            assert_eq!(
                EntityPayload::decode(EntityKindName::$variant, $id, 1, &encoded).unwrap(),
                payload,
                "{} did not round-trip",
                EntityKindName::$variant.as_str()
            );
            assert!(payload.encode("not-an-entity-identity").is_err());
        }};
    }

    let user = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let server = Id::new();
    let run = Id::new();
    let entry = Id::new();
    let skill = Id::new();

    roundtrip!(SpaceSettings, SpaceSettingsDto, json!({}), "singleton");
    roundtrip!(User, UserDto, json!({"id":user}), &user.to_string());
    roundtrip!(Bot, BotDto, json!({"id":bot}), &bot.to_string());
    roundtrip!(
        Computer,
        ComputerDto,
        json!({"id":computer}),
        &computer.to_string()
    );
    roundtrip!(Chat, ChatDto, json!({"id":user}), &user.to_string());
    roundtrip!(Group, GroupDto, json!({"id":user}), &user.to_string());
    roundtrip!(
        Provider,
        ProviderDto,
        json!({"id":server}),
        &server.to_string()
    );
    roundtrip!(Rule, RuleDto, json!({"rule":server}), &server.to_string());
    roundtrip!(
        Skill,
        SkillDto,
        json!({"id":skill,"library":"bot","bot":bot}),
        &skill.to_string()
    );
    roundtrip!(
        McpServer,
        McpServerDto,
        json!({"server":server,"scope":"user","user":user}),
        &server.to_string()
    );
    roundtrip!(
        Plugin,
        PluginDto,
        json!({"plugin":server}),
        &server.to_string()
    );
    roundtrip!(
        VaultEntry,
        VaultEntryDto,
        json!({"entry":entry,"bots":{"chosen":[bot]}}),
        &entry.to_string()
    );
    roundtrip!(
        Memory,
        MemoryDto,
        json!({"memory":server}),
        &server.to_string()
    );
    roundtrip!(
        Board,
        BoardDto,
        json!({"board": server, "canvas": {
            "revision": 2, "content": "Canvas content",
            "updated_at": Timestamp::UNIX_EPOCH, "updated_by": Author::User(user),
        }}),
        &server.to_string()
    );
    roundtrip!(
        RunReply,
        RunReplyDto,
        json!({"run":run,"ordinal":0,"reply":{"run":run,"step":1,"calls":[]}}),
        &tuple_json(&[json!(run), json!(0)])
    );
    roundtrip!(
        RunSteer,
        RunSteerDto,
        json!({"run":run,"ordinal":0,"message":user}),
        &tuple_json(&[json!(run), json!(0)])
    );
    roundtrip!(
        RunAnswer,
        RunAnswerDto,
        json!({"run":run,"step":1,"call":"call","kind":"vault","value":"answer"}),
        &tuple_json(&[json!(run), json!(1), json!("call")])
    );
    roundtrip!(
        ReplySeq,
        ReplySeqDto,
        json!({"run":run,"step":1,"seq":seq(1)}),
        &tuple_json(&[json!(run), json!(1)])
    );
    roundtrip!(
        WaitSkip,
        WaitSkipDto,
        json!({"run":run,"ordinal":0,"skipped":{"call":"call","text":"skipped"}}),
        &tuple_json(&[json!(run), json!(0)])
    );
    roundtrip!(
        Question,
        QuestionDto,
        json!({"question":server}),
        &server.to_string()
    );
    roundtrip!(
        VaultRequest,
        VaultRequestDto,
        json!({"request":server}),
        &server.to_string()
    );
    roundtrip!(
        NotificationMute,
        NotificationMuteDto,
        json!({"user":user,"scope":{"kind":"space"}}),
        &tuple_json(&[json!(user), json!({"kind":"space"})])
    );
    roundtrip!(
        InFlightMode,
        InFlightModeDto,
        json!({"user":user}),
        &user.to_string()
    );
    roundtrip!(
        UserApprovalMode,
        UserApprovalModeDto,
        json!({"user":user,"mode":"never_ask"}),
        &user.to_string()
    );
    roundtrip!(
        PrimaryBot,
        PrimaryBotDto,
        json!({"user":user,"bot":bot}),
        &user.to_string()
    );
    roundtrip!(
        PrimaryBotInitialized,
        UserIdDto,
        json!({"user":user}),
        &user.to_string()
    );
    roundtrip!(
        VaultUse,
        VaultUseDto,
        json!({"entry":entry,"computer":computer}),
        &tuple_json(&[json!(entry), json!(computer)])
    );
    roundtrip!(
        VaultLastUse,
        VaultLastUseDto,
        json!({"entry":entry,"bot":bot}),
        &entry.to_string()
    );
    roundtrip!(
        FirstUse,
        FirstUseDto,
        json!({"bot":bot,"user":user,"computer":computer}),
        &tuple_json(&[json!(bot), json!(user), json!(computer)])
    );
    roundtrip!(
        ScriptRun,
        ScriptRunDto,
        json!({"bot":bot,"user":user,"skill":skill,"script":"run.sh"}),
        &tuple_json(&[json!(bot), json!(user), json!(skill), json!("run.sh")])
    );
    roundtrip!(
        McpCall,
        McpCallDto,
        json!({"bot":bot,"user":user,"server":server,"tool":"read"}),
        &tuple_json(&[json!(bot), json!(user), json!(server), json!("read")])
    );
    roundtrip!(
        OwnerComputer,
        OwnerComputerDto,
        json!({"owner":user,"computer":computer}),
        &tuple_json(&[json!(user), json!(computer)])
    );
    roundtrip!(
        ComputerGrant,
        ComputerGrantDto,
        json!({"computer":computer,"bot":bot}),
        &tuple_json(&[json!(computer), json!(bot)])
    );
    roundtrip!(LocalRun, RunIdDto, json!({"run":run}), &run.to_string());
    roundtrip!(
        RunDeniedCalls,
        RunDeniedCallsDto,
        json!({"run":run,"calls":[]}),
        &run.to_string()
    );
    roundtrip!(ScreenRun, RunIdDto, json!({"run":run}), &run.to_string());
    roundtrip!(
        AppControlRun,
        RunComputerDto,
        json!({"run":run,"computer":computer}),
        &tuple_json(&[json!(run), json!(computer)])
    );
    roundtrip!(
        ScreenGeneration,
        ScreenGenerationDto,
        json!({"computer":computer,"bot":null,"generation":1}),
        &tuple_json(&[json!(computer), Value::Null])
    );
    roundtrip!(
        ScreenMove,
        ScreenMoveDto,
        json!({"bot":bot,"from_computer":computer}),
        &bot.to_string()
    );
    roundtrip!(
        StandingAdmission,
        StandingAdmissionDto,
        json!({"run":run}),
        &run.to_string()
    );
    roundtrip!(
        StandingWork,
        StandingWorkDto,
        json!({"work":server}),
        &server.to_string()
    );

    let model: ModelDto = serde_json::from_value(json!({"id":server,"provider":user})).unwrap();
    let model = EntityPayload::Model(Box::new(model));
    let id = server.to_string();
    let encoded = model.encode(&id).unwrap();
    assert_eq!(
        EntityPayload::decode(EntityKindName::Model, &id, 1, &encoded).unwrap(),
        model
    );
    assert!(model.encode("not-an-entity-identity").is_err());

    let mut active: ActiveRunDto = serde_json::from_value(json!({"id":run})).unwrap();
    active.cwd = Some("/home/ada/project".to_owned());
    active.cwd_configured = true;
    let active = EntityPayload::ActiveRun(Box::new(active));
    let id = run.to_string();
    let encoded = active.encode(&id).unwrap();
    assert_eq!(
        EntityPayload::decode(EntityKindName::ActiveRun, &id, 1, &encoded).unwrap(),
        active
    );
    assert!(active.encode("not-an-entity-identity").is_err());
}

#[test]
fn materializer_coalesces_maps_and_rewrites_vec_suffix_ordinals() {
    let id = Id::new();
    let mut base = State::default();
    base.users.insert(id, user(id));
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(4));
    overlay.remove_user(&id);
    overlay.commit_event();
    overlay.begin_event(seq(5));
    overlay.insert_user(id, user(id));
    overlay.commit_event();
    let delta = overlay.into_delta();
    let mutations =
        EntityMaterializer::mutations_with_options(&delta, &base, &[], dual_write_config())
            .unwrap();
    let mutation = find(&mutations, EntityKindName::User, &id.to_string());
    assert!(
        matches!(mutation.change, EntityChange::Upsert { updated_seq, .. } if updated_seq == seq(5))
    );

    let bot = Id::new();
    let first = rule(Id::new(), bot, id);
    let second = rule(Id::new(), bot, id);
    let mut base = State::default();
    base.rules = vec![first.clone(), second.clone()];
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(7));
    overlay.remove_rule(&first.rule);
    overlay.commit_event();
    let delta = overlay.into_delta();
    let mutations =
        EntityMaterializer::mutations_with_options(&delta, &base, &[], dual_write_config())
            .unwrap();
    assert!(matches!(
        find(&mutations, EntityKindName::Rule, &first.rule.to_string()).change,
        EntityChange::Delete { updated_seq } if updated_seq == seq(7)
    ));
    let mutation = find(&mutations, EntityKindName::Rule, &second.rule.to_string());
    let EntityChange::Upsert { data_json, .. } = &mutation.change else {
        panic!("the shifted suffix must be rewritten");
    };
    let EntityPayload::Rule(dto) = EntityPayload::decode(
        EntityKindName::Rule,
        &second.rule.to_string(),
        mutation.dto_version,
        data_json,
    )
    .unwrap() else {
        panic!("wrong payload");
    };
    assert_eq!(dto.ordinal, 0);
}

#[test]
fn vault_saved_replacement_ordinals_match_a_full_rebuild() {
    for replaced_position in [0, 1] {
        let owner = Id::new();
        let entries = (0..3)
            .map(|index| neha_record::state::VaultView {
                entry: Id::new(),
                owner,
                kind: VaultKind::Secret,
                name: format!("entry-{index}"),
                label: format!("Entry {index}"),
                hint: "used by a Bot".to_owned(),
                bots: VaultBots::All,
                template: None,
                schema: None,
                values: None,
                ephemeral_run: None,
                sealed: None,
                seq: seq(1),
            })
            .collect::<Vec<_>>();
        let mut base = State::default();
        base.vault = entries.clone();
        let replaced = entries[replaced_position].entry;
        let replacement = neha_record::state::VaultView {
            entry: Id::new(),
            seq: seq(8),
            ..entries[replaced_position].clone()
        };

        // This is the delta produced by VaultSaved { replaced: Some(...) }:
        // retain removes the old slot and push appends the replacement.
        let mut overlay = OverlayState::new(&base, ReadSet::all());
        overlay.begin_event(seq(8));
        overlay.retain_vault(|entry| entry.entry != replaced);
        overlay.push_vault_entry(replacement.clone());
        overlay.commit_event();
        let delta = overlay.into_delta();
        let mutations =
            EntityMaterializer::mutations_with_options(&delta, &base, &[], dual_write_config())
                .unwrap();
        let actual = mutations
            .iter()
            .filter_map(|mutation| {
                let EntityChange::Upsert { data_json, .. } = &mutation.change else {
                    return None;
                };
                let EntityPayload::VaultEntry(dto) = EntityPayload::decode(
                    EntityKindName::VaultEntry,
                    &mutation.entity_id,
                    mutation.dto_version,
                    data_json,
                )
                .unwrap() else {
                    panic!("wrong payload");
                };
                Some((dto.entry, dto.ordinal))
            })
            .collect::<std::collections::BTreeMap<_, _>>();

        let mut rebuilt = base.clone();
        delta.apply_to(&mut rebuilt);
        let mut overlay = OverlayState::new(&rebuilt, ReadSet::all());
        overlay.begin_event(seq(9));
        for entry in &rebuilt.vault {
            overlay
                .vault_entry_mut(&entry.entry)
                .unwrap()
                .label
                .push('!');
        }
        overlay.commit_event();
        let mutations = EntityMaterializer::mutations_with_options(
            &overlay.into_delta(),
            &rebuilt,
            &[],
            dual_write_config(),
        )
        .unwrap();
        let expected = mutations
            .iter()
            .filter_map(|mutation| {
                let EntityChange::Upsert { data_json, .. } = &mutation.change else {
                    return None;
                };
                let EntityPayload::VaultEntry(dto) = EntityPayload::decode(
                    EntityKindName::VaultEntry,
                    &mutation.entity_id,
                    mutation.dto_version,
                    data_json,
                )
                .unwrap() else {
                    panic!("wrong payload");
                };
                Some((dto.entry, dto.ordinal))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let expected = expected
            .into_iter()
            .filter(|(id, _)| actual.contains_key(id))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(actual, expected, "replaced position {replaced_position}");
        assert_eq!(actual.get(&replacement.entry), Some(&2));
    }
}

#[test]
fn active_run_screen_guard_fields_each_trigger_an_entity_update() {
    for touched in [
        "observation",
        "decision",
        "pictureless_decision",
        "required",
    ] {
        let run = run(Id::new());
        let mut base = State::default();
        base.runs.insert(run.id, run.clone());
        let mut overlay = OverlayState::new(&base, ReadSet::all());
        overlay.begin_event(seq(8));
        match touched {
            "observation" => {
                overlay.insert_run_observation(run.id, 9);
            }
            "decision" => {
                overlay.insert_run_decision(run.id, Some(9));
            }
            "pictureless_decision" => {
                overlay.insert_run_decision(run.id, None);
            }
            "required" => {
                overlay.insert_observation_required(run.id);
            }
            _ => unreachable!(),
        }
        overlay.commit_event();
        let delta = overlay.into_delta();
        assert!(
            delta.runs.changes.is_empty(),
            "{touched} must not need a RunView touch"
        );
        let mutations =
            EntityMaterializer::mutations_with_options(&delta, &base, &[], dual_write_config())
                .unwrap();
        let mutation = find(&mutations, EntityKindName::ActiveRun, &run.id.to_string());
        let EntityChange::Upsert { data_json, .. } = &mutation.change else {
            panic!("the active Run must be rewritten");
        };
        let EntityPayload::ActiveRun(dto) = EntityPayload::decode(
            EntityKindName::ActiveRun,
            &run.id.to_string(),
            mutation.dto_version,
            data_json,
        )
        .unwrap() else {
            panic!("wrong payload");
        };
        assert_eq!(dto.run_observation, (touched == "observation").then_some(9));
        assert_eq!(
            dto.run_decision,
            match touched {
                "decision" => Some(Some(9)),
                "pictureless_decision" => Some(None),
                _ => None,
            }
        );
        assert_eq!(dto.observation_required, touched == "required");

        let mut restored = base;
        if let Some(observation) = dto.run_observation {
            restored.insert_run_observation(run.id, observation);
        }
        if let Some(decision) = dto.run_decision {
            restored.insert_run_decision(run.id, decision);
        }
        if dto.observation_required {
            restored.insert_observation_required(run.id);
        }
        assert_eq!(
            restored.screen_input_is_stale(run.id, run.computer.unwrap(), run.bot),
            touched != "pictureless_decision",
            "{touched} changed the restored screen guard"
        );
    }
}

#[test]
fn vec_suffix_rewrite_uses_the_latest_point_touch_and_matches_incremental_writes() {
    let first = skill(Id::new(), "first");
    let second = skill(Id::new(), "second");
    let mut base = State::default();
    base.skills = vec![first.clone(), second.clone()];

    let mut batch = OverlayState::new(&base, ReadSet::all());
    batch.begin_event(seq(1));
    batch.remove_skill(&first.id);
    batch.commit_event();
    batch.begin_event(seq(2));
    batch.skill_mut(&second.id).unwrap().name = "second-updated".to_owned();
    batch.commit_event();
    let batch_mutations = EntityMaterializer::mutations_with_options(
        &batch.into_delta(),
        &base,
        &[],
        dual_write_config(),
    )
    .unwrap();
    let batch_row = find(
        &batch_mutations,
        EntityKindName::Skill,
        &second.id.to_string(),
    );
    assert!(matches!(
        batch_row.change,
        EntityChange::Upsert { updated_seq, .. } if updated_seq == seq(2)
    ));

    let mut state = base.clone();
    let mut incremental = Vec::new();
    for event_seq in [1, 2] {
        let delta = {
            let mut overlay = OverlayState::new(&state, ReadSet::all());
            overlay.begin_event(seq(event_seq));
            if event_seq == 1 {
                overlay.remove_skill(&first.id);
            } else {
                overlay.skill_mut(&second.id).unwrap().name = "second-updated".to_owned();
            }
            overlay.commit_event();
            overlay.into_delta()
        };
        incremental.extend(
            EntityMaterializer::mutations_with_options(&delta, &state, &[], dual_write_config())
                .unwrap(),
        );
        delta.apply_to(&mut state);
    }
    let incremental_row = incremental
        .iter()
        .rev()
        .find(|mutation| {
            mutation.kind == EntityKindName::Skill && mutation.entity_id == second.id.to_string()
        })
        .unwrap();
    assert_eq!(batch_row, incremental_row);
}

#[test]
fn batched_and_incremental_entity_rows_match_across_deletes_and_run_cascades() {
    let first = skill(Id::new(), "first");
    let second = skill(Id::new(), "second");
    let run = run(Id::new());
    let mut base = State::default();
    base.skills = vec![first.clone(), second.clone()];
    base.runs.insert(run.id, run.clone());
    base.replies.insert(
        run.id,
        vec![RunReply {
            run: run.id,
            step: 1,
            consumed_steers: Vec::new(),
            content: Some("working".to_owned()),
            calls: Vec::new(),
            usage: None,
            decision: None,
            consumed_deliveries: Vec::new(),
        }],
    );
    base.run_steers.insert(run.id, vec![Id::new()]);
    base.vault_answers
        .insert((run.id, 1, "call".to_owned()), "answer".to_owned());
    base.insert_reply_seq((run.id, 1), seq(0));
    base.wait_skips.insert(run.id, run.steps[0].skipped.clone());

    let apply_step = |overlay: &mut OverlayState<'_>, step: i64| match step {
        1 => {
            overlay.remove_skill(&first.id);
        }
        2 => {
            overlay.skill_mut(&second.id).unwrap().name = "second-updated".to_owned();
        }
        3 => {
            let active = run_mut(overlay, run.id);
            active.status = RunStatus::Succeeded;
            active.approval = None;
            active.vault_request = None;
            active.question = None;
            overlay.remove_reply(&run.id);
            overlay.remove_run_steer(&run.id);
            overlay.retain_vault_answers(|(known, _, _), _| *known != run.id);
            overlay.retain_reply_seqs(|(known, _), _| *known != run.id);
            overlay.remove_wait_skip(&run.id);
        }
        _ => unreachable!(),
    };
    let normalize = |mutations: &[EntityMutation]| {
        mutations
            .iter()
            .map(|mutation| {
                let key = match &mutation.change {
                    EntityChange::DeleteRunChildren { run, .. } => {
                        ("run_children".to_owned(), run.to_string())
                    }
                    _ => (format!("{:?}", mutation.kind), mutation.entity_id.clone()),
                };
                (key, mutation.clone())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };

    let mut batch = OverlayState::new(&base, ReadSet::all());
    for step in 1..=3 {
        batch.begin_event(seq(step));
        apply_step(&mut batch, step);
        batch.commit_event();
    }
    let batch_rows = normalize(
        &EntityMaterializer::mutations_with_options(
            &batch.into_delta(),
            &base,
            &[],
            dual_write_config(),
        )
        .unwrap(),
    );

    let mut state = base.clone();
    let mut incremental = Vec::new();
    for step in 1..=3 {
        let delta = {
            let mut overlay = OverlayState::new(&state, ReadSet::all());
            overlay.begin_event(seq(step));
            apply_step(&mut overlay, step);
            overlay.commit_event();
            overlay.into_delta()
        };
        incremental.extend(
            EntityMaterializer::mutations_with_options(&delta, &state, &[], dual_write_config())
                .unwrap(),
        );
        delta.apply_to(&mut state);
    }
    assert_eq!(batch_rows, normalize(&incremental));
}

#[test]
fn materializer_expands_active_runs_and_cascades_finished_children() {
    let mut run = run(Id::new());
    run.status = RunStatus::Running;
    let empty_base = State::default();
    let mut overlay = OverlayState::new(&empty_base, ReadSet::all());
    overlay.begin_event(seq(8));
    overlay.insert_run(run.id, run.clone());
    overlay.reply_entry(run.id).push(RunReply {
        run: run.id,
        step: 1,
        consumed_steers: Vec::new(),
        content: Some("hello".to_owned()),
        calls: Vec::new(),
        usage: None,
        decision: None,
        consumed_deliveries: Vec::new(),
    });
    overlay.insert_vault_answer((run.id, 1, "call-1".to_owned()), "secret".to_owned());
    overlay.insert_reply_seq((run.id, 1), seq(8));
    overlay.insert_wait_skip(run.id, run.steps[0].skipped.clone());
    overlay.commit_event();
    let delta = overlay.into_delta();
    let mutations =
        EntityMaterializer::mutations_with_options(&delta, &empty_base, &[], dual_write_config())
            .unwrap();
    for (kind, id) in [
        (EntityKindName::ActiveRun, run.id.to_string()),
        (
            EntityKindName::RunReply,
            tuple_json(&[json!(run.id), json!(0)]),
        ),
        (
            EntityKindName::RunAnswer,
            tuple_json(&[json!(run.id), json!(1), json!("call-1")]),
        ),
        (
            EntityKindName::ReplySeq,
            tuple_json(&[json!(run.id), json!(1)]),
        ),
        (
            EntityKindName::WaitSkip,
            tuple_json(&[json!(run.id), json!(0)]),
        ),
    ] {
        assert!(matches!(
            find(&mutations, kind, &id).change,
            EntityChange::Upsert { .. }
        ));
    }

    let mut base = State::default();
    base.runs.insert(run.id, run.clone());
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(9));
    let finished = run_mut(&mut overlay, run.id);
    finished.status = RunStatus::Succeeded;
    finished.approval = None;
    finished.vault_request = None;
    finished.question = None;
    overlay.remove_reply(&run.id);
    overlay.retain_vault_answers(|(known, _, _), _| *known != run.id);
    overlay.remove_wait_skip(&run.id);
    overlay.retain_reply_seqs(|(known, _), _| *known != run.id);
    overlay.commit_event();
    let delta = overlay.into_delta();
    let mutations =
        EntityMaterializer::mutations_with_options(&delta, &base, &[], dual_write_config())
            .unwrap();
    assert!(mutations.iter().any(|mutation| {
        mutation.kind == EntityKindName::ActiveRun
            && mutation.entity_id == run.id.to_string()
            && matches!(mutation.change, EntityChange::Delete { updated_seq } if updated_seq == seq(9))
    }));
    let cascade_seq = mutations
        .iter()
        .find_map(|mutation| match &mutation.change {
            EntityChange::DeleteRunChildren {
                run: known,
                updated_seq,
            } if *known == run.id => Some(*updated_seq),
            _ => None,
        })
        .unwrap();
    assert_eq!(cascade_seq, seq(9));
}

#[test]
fn a_bot_cascade_scopes_run_child_deletion_and_suppresses_per_id_deletes() {
    let owner = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut run = run(Id::new());
    run.bot = bot;
    run.chat = chat;
    run.status = RunStatus::Cancelled;
    let run_id = run.id;
    let mut base = State::default();
    base.runs.insert(run_id, run);
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(9));
    overlay.remove_run(&run_id);
    overlay.commit_event();
    let events = vec![Event {
        seq: seq(9),
        kind: EventKind::BotDeleted,
        version: KIND_VERSION,
        at: Timestamp::UNIX_EPOCH,
        author: Author::User(owner),
        acting: None,
        command: Some(Id::new()),
        data: json!({"bot":bot,"deleted_by":owner,"groups":[]}),
    }];
    let scopes = crate::projection::run_scopes(&base.chats, &events).unwrap();
    let mutations = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &scopes,
        dual_write_config(),
    )
    .unwrap();
    assert_eq!(
        mutations
            .iter()
            .filter(|mutation| matches!(
                mutation.change,
                EntityChange::DeleteRunScope {
                    scope: RunScope::Bot { bot: scope_bot, .. },
                } if scope_bot == bot
            ))
            .count(),
        1,
        "{mutations:#?}"
    );
    assert!(!mutations.iter().any(|mutation| matches!(
        mutation.change,
        EntityChange::DeleteRunChildren { run, .. } if run == run_id
    )));
    assert!(!mutations.iter().any(|mutation| {
        mutation.entity_id == run_id.to_string()
            && matches!(mutation.change, EntityChange::Delete { .. })
    }));
}

async fn prefix_delete_fixture() -> sqlx::SqliteConnection {
    let mut connection = sqlx::SqliteConnection::connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE space_entities (\
           kind TEXT NOT NULL, entity_id TEXT NOT NULL, dto_version INTEGER NOT NULL, \
           data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, \
           PRIMARY KEY (kind, entity_id))",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    connection
}

async fn insert_entity(connection: &mut sqlx::SqliteConnection, kind: &str, entity_id: &str) {
    sqlx::query(
        "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         VALUES (?, ?, 1, '{}', 1)",
    )
    .bind(kind)
    .bind(entity_id)
    .execute(&mut *connection)
    .await
    .unwrap();
}

#[tokio::test]
async fn sqlite_run_prefix_delete_probes_the_entity_index() {
    let mut connection = prefix_delete_fixture().await;
    let runs = vec!["run-a".to_owned(), "run-b".to_owned(), "run-c".to_owned()];
    for run in &runs {
        insert_entity(&mut connection, "run_reply", &format!("[\"{run}\",0]")).await;
        insert_entity(&mut connection, "run_reply", &format!("[\"{run}\",1]")).await;
    }
    insert_entity(&mut connection, "run_reply", "[\"decoy\",0]").await;
    insert_entity(&mut connection, "run_steer", "[\"run-a\",0]").await;

    let sql = super::sqlite::run_prefix_delete_sql(runs.len());
    let plan = sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
        .fetch_all(&mut connection)
        .await
        .unwrap();
    let detail = plan
        .iter()
        .map(|row| row.get::<String, _>("detail"))
        .collect::<Vec<_>>();
    assert!(
        detail.iter().any(|line| {
            line.contains("USING COVERING INDEX")
                && line.contains("kind=?")
                && line.contains("entity_id>?")
                && line.contains("entity_id<?")
        }),
        "the VALUES ranges must seek the composite entity index: {detail:?}"
    );
    assert!(
        !detail
            .iter()
            .any(|line| line.starts_with("SCAN space_entities")),
        "the delete must not scan the kind: {detail:?}"
    );

    super::sqlite::delete_entities_by_run_prefix(&mut connection, EntityKindName::RunReply, &runs)
        .await
        .unwrap();
    let remaining = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM space_entities")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(remaining, 2, "only the decoy rows survive");
    let decoy_kind: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE kind = 'run_reply'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(decoy_kind, 1);
}

#[tokio::test]
async fn sqlite_run_prefix_delete_chunks_many_runs_and_keeps_decoys() {
    let mut connection = prefix_delete_fixture().await;
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 1000) \
         INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         SELECT 'run_reply', '[\"scope-' || x || '\",0]', 1, '{}', 1 FROM n",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 500) \
         INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         SELECT 'run_reply', '[\"other-' || x || '\",0]', 1, '{}', 1 FROM n",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 500) \
         INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         SELECT 'run_steer', '[\"scope-' || x || '\",0]', 1, '{}', 1 FROM n",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let runs = (1..=1000)
        .map(|index| format!("scope-{index}"))
        .collect::<Vec<_>>();
    super::sqlite::delete_entities_by_run_prefix(&mut connection, EntityKindName::RunReply, &runs)
        .await
        .unwrap();
    let scoped: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities \
         WHERE kind = 'run_reply' AND entity_id LIKE '[\"scope-%'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(scoped, 0, "every chunked range is removed");
    let other_kind: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE kind = 'run_steer'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(other_kind, 500, "another kind is untouched");
    let decoys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities \
         WHERE kind = 'run_reply' AND entity_id LIKE '[\"other-%'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(decoys, 500);
}

#[test]
fn subagent_answers_reuse_the_unique_run_answer_identity() {
    let run = run(Id::new());
    let key = (run.id, 1, "call-subagent".to_owned());
    let mut base = State::default();
    base.runs.insert(run.id, run);
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(10));
    overlay.insert_vault_answer(key.clone(), "vault".to_owned());
    overlay.insert_subagent_answer(key, "subagent".to_owned());
    overlay.commit_event();

    let error = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &[],
        dual_write_config(),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        super::materialize::EntityMaterializeError::Duplicate { .. }
    ));
}

#[test]
fn materializer_retains_only_pending_or_active_referenced_cards() {
    let run = run(Id::new());
    let question_id = Id::new();
    let card = neha_record::state::QuestionView {
        question: question_id,
        message: Id::new(),
        run: run.id,
        chat: run.chat,
        bot: run.bot,
        acting: run.acting,
        step: 1,
        index: 0,
        call: "call-q".to_owned(),
        input: neha::record::QuestionInput {
            text: "Continue?".to_owned(),
            options: None,
            detail: None,
        },
        decision: None,
        answer: None,
        expired: false,
        closed: false,
        expires_at: None,
        seq: seq(1),
    };
    let mut base = State::default();
    let mut active = run.clone();
    active.status = RunStatus::Waiting;
    active.question = Some(question_id);
    base.runs.insert(run.id, active);
    base.questions.insert(question_id, card.clone());

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(10));
    run_mut(&mut overlay, run.id).status = RunStatus::Succeeded;
    run_mut(&mut overlay, run.id).question = None;
    let neha_record::state::Lookup::Loaded(question) = overlay.question_mut(&question_id) else {
        panic!("question must be loaded");
    };
    question.expires_at = Some(Timestamp::UNIX_EPOCH);
    overlay.commit_event();
    let mutations = EntityMaterializer::mutations_with_options(
        &overlay.clone().into_delta(),
        &base,
        &[],
        dual_write_config(),
    )
    .unwrap();
    assert!(matches!(
        find(
            &mutations,
            EntityKindName::Question,
            &question_id.to_string()
        )
        .change,
        EntityChange::Upsert { .. }
    ));

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(11));
    run_mut(&mut overlay, run.id).status = RunStatus::Succeeded;
    run_mut(&mut overlay, run.id).question = None;
    let neha_record::state::Lookup::Loaded(question) = overlay.question_mut(&question_id) else {
        panic!("question must be loaded");
    };
    question.closed = true;
    overlay.commit_event();
    let mutations = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &[],
        dual_write_config(),
    )
    .unwrap();
    assert!(matches!(
        find(&mutations, EntityKindName::Question, &question_id.to_string()).change,
        EntityChange::Delete { updated_seq } if updated_seq == seq(11)
    ));
}

#[test]
fn materializer_rejects_duplicate_ids_and_keeps_group_history() {
    let server = mcp(Id::new());
    let mut base = State::default();
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(12));
    overlay.push_mcp(server.clone());
    overlay.push_mcp(server);
    overlay.commit_event();
    let error = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &[],
        dual_write_config(),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        super::materialize::EntityMaterializeError::Duplicate { .. }
    ));

    let group = Id::new();
    let task = Id::new();
    let run = Id::new();
    base.groups.insert(
        group,
        GroupView {
            description: None,
            id: group,
            owner: Id::new(),
            name: "group".to_owned(),
            created: Timestamp::UNIX_EPOCH,
            members: Vec::new(),
            everyone: None,
            status: ChatStatus::Idle,
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            background: None,
            canvas: None,
            canvas_present: None,
            last_message_preview: None,
        },
    );
    base.tasks.insert(
        task,
        TaskView {
            task,
            group,
            root_message: Id::new(),
            thread: Id::new(),
            owner: Id::new(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: neha::record::TaskState::Ready,
            active_run: Some(run),
            claimed_by: None,
            created: Timestamp::UNIX_EPOCH,
            changed_seq: seq(1),
        },
    );
    base.runs.insert(run, super::tests::run(run));
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(13));
    overlay.remove_group(&group);
    overlay.remove_group_threads(group);
    overlay.commit_event();
    let mutations = EntityMaterializer::mutations_with_options(
        &overlay.into_delta(),
        &base,
        &[],
        crate::entities::DualWriteOptions {
            large_collections: false,
            core_entities: true,
            config_entities: false,
        },
    )
    .unwrap();
    assert!(mutations.iter().any(|mutation| {
        mutation.kind == EntityKindName::Group
            && matches!(mutation.change, EntityChange::Delete { .. })
    }));
    assert!(
        !mutations
            .iter()
            .any(|mutation| mutation.kind == EntityKindName::ActiveRun)
    );
}

#[test]
fn batched_and_incremental_plans_converge_to_the_same_entity_rows() {
    let owner = Id::new();
    let member = Id::new();
    let event = |kind, author, data, sequence: i64| Event {
        seq: seq(sequence),
        kind,
        version: KIND_VERSION,
        at: Timestamp::UNIX_EPOCH,
        author,
        acting: None,
        command: Some(Id::new()),
        data,
    };
    let events = vec![
        event(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name":"Owner","is_admin":true}),
            1,
        ),
        event(
            EventKind::UserJoined,
            Author::User(member),
            json!({"display_name":"Member","is_admin":false}),
            2,
        ),
        event(
            EventKind::UserUpdated,
            Author::User(owner),
            json!({"user":member,"role":"admin"}),
            3,
        ),
        event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            json!({"welcome_bot":false,"standing_work_paused":true}),
            4,
        ),
    ];
    let rows = |mutations: &[EntityMutation]| {
        mutations
            .iter()
            .filter_map(|mutation| match &mutation.change {
                EntityChange::Upsert {
                    data_json,
                    updated_seq,
                } => Some((
                    (mutation.kind, mutation.entity_id.clone()),
                    (mutation.dto_version, data_json.clone(), *updated_seq),
                )),
                EntityChange::Delete { .. }
                | EntityChange::DeleteRunChildren { .. }
                | EntityChange::DeleteRunScope { .. }
                | EntityChange::DeleteMemoryBot { .. }
                | EntityChange::DeleteVaultRequestBot { .. }
                | EntityChange::DeleteVaultRequestScope { .. } => None,
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };

    let base = State::default();
    let wakeup = WakeupState::from_state(&base).unwrap();
    let batch = CommitPlan::build(
        &base,
        Seq::ZERO,
        events.clone(),
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    let batch_rows = rows(batch.entity_mutations());

    let mut state = base;
    let mut wakeup = wakeup;
    let mut cursor = Seq::ZERO;
    let mut incremental = std::collections::BTreeMap::new();
    for event in events {
        let plan = CommitPlan::build(
            &state,
            cursor,
            vec![event.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        incremental.extend(rows(plan.entity_mutations()));
        let previous = cursor;
        cursor = event.seq;
        plan.apply(previous, &mut state, &mut wakeup).unwrap();
    }
    assert_eq!(batch_rows, incremental);
}

#[test]
fn locked_bot_folders_survive_materialization_and_hydration() {
    let (owner, computer, bot) = (Id::new(), Id::new(), Id::new());
    let computer_dto: ComputerDto = serde_json::from_value(json!({
        "entity": "computer",
        "id": computer,
        "owner": owner,
        "kind": "local",
        "workspace": "/home/ada/Neha",
        "name": "Laptop",
        "default_working_dir": "/home/ada/project",
    }))
    .unwrap();
    let bot_dto: BotDto = serde_json::from_value(json!({
        "entity": "bot",
        "id": bot,
        "owner": owner,
        "name": "Scout",
        "computer": computer,
        "chat": Id::new(),
        "workspace_dir": "Scout",
        "working_dir": "/home/ada/project",
    }))
    .unwrap();
    let bot_view = BotView::from(bot_dto);
    let state = super::hydrate_hot_state(
        &[],
        &HotProjectionRows {
            computers: vec![crate::projection::ComputerRow::from_dto(&computer_dto).unwrap()],
            bots: vec![crate::projection::BotRow::from_view(&bot_view).unwrap()],
            space_settings: vec![
                crate::projection::SpaceSettingsRow::from_state(&State::default(), seq(1)).unwrap(),
            ],
            ..HotProjectionRows::default()
        },
    )
    .unwrap();
    assert_eq!(state.computers[&computer].workspace, "/home/ada/Neha");
    assert_eq!(state.bots[&bot].workspace_dir.as_deref(), Some("Scout"));
    assert_eq!(state.bots[&bot].effective_workspace_dir(), "Scout");

    // Materialization writes the locked Bot folder, and the retired Computer
    // default folder is not part of the stored shape.
    let encoded = EntityPayload::Computer(ComputerDto::from(&state.computers[&computer]))
        .encode(&computer.to_string())
        .unwrap();
    let value: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(value["workspace"], "/home/ada/Neha");
    assert!(value.get("default_working_dir").is_none(), "{value}");
    let encoded = EntityPayload::Bot(BotDto::from(&state.bots[&bot]))
        .encode(&bot.to_string())
        .unwrap();
    let value: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(value["workspace_dir"], "Scout");
    assert!(value.get("working_dir").is_none(), "{value}");

    // A row written before names were locked reads with none and falls back
    // to the Bot's id; historical keys of either kind are ignored.
    let old_bot = serde_json::from_value::<BotDto>(json!({
        "entity": "bot",
        "id": bot,
        "working_dir": "/home/ada/legacy",
    }))
    .unwrap();
    assert_eq!(old_bot.workspace_dir, None);
    assert_eq!(
        BotView::from(old_bot).effective_workspace_dir(),
        bot.to_string()
    );
    let old_computer = serde_json::from_value::<ComputerDto>(json!({
        "entity": "computer",
        "id": computer,
        "default_working_dir": "/home/ada/legacy",
    }))
    .unwrap();
    assert_eq!(old_computer.workspace, None);
}
