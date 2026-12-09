use neha::id::Id;
use neha::record::{
    ActionStatus, ApprovalReason, Author, BotAccess, ComputerSharing, Event, EventKind,
    KIND_VERSION, McpScope, RunOrigin, RunReply, RunStatus, RunWaitReason, SkippedCall,
    StandingSchedule, StandingTrigger,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind};
use serde_json::{Value, json};
use sqlx::{Connection as _, Row};

use crate::commit::CommitPlan;
use crate::projection::RunScope;
use crate::state::WakeupState;
use crate::state::{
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
        seq: seq(1),
    }
}

fn skill(id: Id, name: &str) -> crate::state::SkillView {
    crate::state::SkillView {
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
        computer: Some(Id::new()),
        access: Some(AccessView {
            full_access: true,
            grants: vec!["/tmp".to_owned()],
            cwd_writable: true,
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
        }],
        plan: Vec::new(),
        waiting: Some(crate::state::RunWaitView {
            reason: RunWaitReason::Takeover,
            text: Some("screen".to_owned()),
            answer: None,
            request: Some(Id::new()),
        }),
    }
}

fn approval(id: Id, run: Id) -> ApprovalView {
    ApprovalView {
        approval: id,
        run,
        bot: Id::new(),
        computer: Id::new(),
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
        cwd: None,
        path_style: None,
        cautions: Vec::new(),
        decided: None,
        expires_at: None,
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
        time_zone: "UTC".to_owned(),
        paused: false,
        done: false,
        next_due: None,
        failures: 2,
        seq: seq(1),
        trigger_generation: 4,
        last_failed_run: Some(Id::new()),
        fingerprint: Some("fingerprint".to_owned()),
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
    let approval_dto = ApprovalDto {
        ordinal: 0,
        ..ApprovalDto::from(&approval(Id::new(), run.id))
    };
    let work = StandingWorkDto::from(&standing(Id::new()));
    let cases = [
        (
            EntityKindName::RunStep,
            run.steps[0].index.to_string(),
            EntityPayload::RunStep(step),
        ),
        (
            EntityKindName::RunAction,
            run.actions[0].id.to_string(),
            EntityPayload::RunAction(action),
        ),
        (
            EntityKindName::ActiveRun,
            run.id.to_string(),
            EntityPayload::ActiveRun(Box::new(active)),
        ),
        (
            EntityKindName::Approval,
            approval_dto.card.approval.to_string(),
            EntityPayload::Approval(approval_dto),
        ),
        (
            EntityKindName::StandingWork,
            work.work.to_string(),
            EntityPayload::StandingWork(work),
        ),
    ];
    let mut checked = 0;
    for (kind, _, payload) in &cases {
        let id = match kind {
            EntityKindName::RunStep => tuple_json(&[json!(run.id), json!(1)]),
            EntityKindName::RunAction => run.actions[0].id.to_string(),
            EntityKindName::ActiveRun => run.id.to_string(),
            EntityKindName::Approval => cases[3].1.clone(),
            EntityKindName::StandingWork => cases[4].1.clone(),
            _ => unreachable!(),
        };
        let encoded = payload.encode(&id).unwrap();
        assert_eq!(
            EntityPayload::decode(*kind, &id, 1, &encoded).unwrap(),
            *payload
        );
    }
    let step_wire = serde_json::to_value(&run.steps[0]).unwrap();
    let step_entity = serde_json::to_value(&cases[0].2).unwrap();
    assert!(step_wire.get("skipped").is_none());
    assert!(step_entity.get("skipped").is_some());
    checked += 1;
    let action_wire = serde_json::to_value(&run.actions[0]).unwrap();
    let action_entity = serde_json::to_value(&cases[1].2).unwrap();
    for field in ["finished", "shell"] {
        assert!(action_wire.get(field).is_none());
        assert!(action_entity.get(field).is_some());
        checked += 1;
    }
    let run_wire = serde_json::to_value(&run).unwrap();
    let run_entity = serde_json::to_value(&cases[2].2).unwrap();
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
    let approval_entity = serde_json::to_value(&cases[3].2).unwrap();
    assert!(approval_wire.get("handoff").is_none());
    assert!(approval_entity.get("handoff").is_some());
    checked += 1;
    let work_wire = serde_json::to_value(standing(Id::new())).unwrap();
    let work_entity = serde_json::to_value(&cases[4].2).unwrap();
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
fn subagent_run_and_consumed_delivery_state_round_trip_through_materialization() {
    let mut run = run(Id::new());
    run.origin = RunOrigin::Subagent;
    run.subagent = Some(Id::new());
    run.subagent_title = Some("Research".to_owned());
    run.subagent_parent = Some(Id::new());
    run.input = Some("Find the answer".to_owned());
    run.result = Some("The answer".to_owned());
    run.delivered = true;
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
    let mutations = EntityMaterializer::mutations(&overlay.into_delta(), &base, &[]).unwrap();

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
    let active: ActiveRunDto = serde_json::from_value(json!({"id": id})).unwrap();
    assert_eq!(active.usage_seq, Seq::ZERO);
    assert_eq!(active.status, RunStatus::Queued);

    let computer = ComputerView {
        id,
        owner: Id::new(),
        kind: "hosted".to_owned(),
        online: true,
        workspace: "/deployment/specific".to_owned(),
        name: "hosted".to_owned(),
        sharing: ComputerSharing::Exclusive,
        space: false,
        screen: true,
        supports_local_viewing: true,
        supports_local_control: true,
        screen_viewers: Some(2),
        app_control: true,
        permissions: Vec::new(),
        asleep: false,
        starting: false,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        path_style: neha::folder::PathStyle::Posix,
        sandboxed: Some(false),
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
        thinking: None,
        model: None,
        model_name: None,
        skills: Vec::new(),
        mcps: Vec::new(),
        picture: None,
        response_mode: neha::surface::BotResponseMode::Mentions,
        usage: Default::default(),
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
            EntityKindName::VaultEntry,
            json!({"entity":"vault_entry","entry":id,"bots":{"chosen":[]}}),
        ),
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
    let action = Id::new();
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
    roundtrip!(
        Model,
        ModelDto,
        json!({"id":server,"provider":user}),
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
        json!({"board":server}),
        &server.to_string()
    );
    roundtrip!(Task, TaskDto, json!({"task":server}), &server.to_string());
    roundtrip!(
        PageAcl,
        PageAclDto,
        json!({"page":server}),
        &server.to_string()
    );
    roundtrip!(
        RunStep,
        StepDto,
        json!({"run":run,"index":1}),
        &tuple_json(&[json!(run), json!(1)])
    );
    roundtrip!(
        RunAction,
        ActionDto,
        json!({"id":action,"run":run}),
        &action.to_string()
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
        Approval,
        ApprovalDto,
        json!({"approval":server}),
        &server.to_string()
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
        RunIdDto,
        json!({"run":run}),
        &run.to_string()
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

    let active: ActiveRunDto = serde_json::from_value(json!({"id":run})).unwrap();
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
    let mutations = EntityMaterializer::mutations(&delta, &base, &[]).unwrap();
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
    let mutations = EntityMaterializer::mutations(&delta, &base, &[]).unwrap();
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
            .map(|index| crate::state::VaultView {
                entry: Id::new(),
                owner,
                kind: VaultKind::Secret,
                name: format!("entry-{index}"),
                label: format!("Entry {index}"),
                hint: "used by a Bot".to_owned(),
                bots: VaultBots::All,
                sealed: None,
                seq: seq(1),
            })
            .collect::<Vec<_>>();
        let mut base = State::default();
        base.vault = entries.clone();
        let replaced = entries[replaced_position].entry;
        let replacement = crate::state::VaultView {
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
        let mutations = EntityMaterializer::mutations(&delta, &base, &[]).unwrap();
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
        let mutations =
            EntityMaterializer::mutations(&overlay.into_delta(), &rebuilt, &[]).unwrap();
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
        let mutations = EntityMaterializer::mutations(&delta, &base, &[]).unwrap();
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
    let batch_mutations = EntityMaterializer::mutations(&batch.into_delta(), &base, &[]).unwrap();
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
        incremental.extend(EntityMaterializer::mutations(&delta, &state, &[]).unwrap());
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
    let batch_rows =
        normalize(&EntityMaterializer::mutations(&batch.into_delta(), &base, &[]).unwrap());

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
        incremental.extend(EntityMaterializer::mutations(&delta, &state, &[]).unwrap());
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
    let mutations = EntityMaterializer::mutations(&delta, &empty_base, &[]).unwrap();
    for (kind, id) in [
        (EntityKindName::ActiveRun, run.id.to_string()),
        (
            EntityKindName::RunStep,
            tuple_json(&[json!(run.id), json!(1)]),
        ),
        (EntityKindName::RunAction, run.actions[0].id.to_string()),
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
    let mutations = EntityMaterializer::mutations(&delta, &base, &[]).unwrap();
    assert!(mutations.iter().any(|mutation| {
        mutation.kind == EntityKindName::ActiveRun
            && mutation.entity_id == run.id.to_string()
            && matches!(mutation.change, EntityChange::Delete { updated_seq } if updated_seq == seq(9))
    }));
    let cascade = mutations
        .iter()
        .find_map(|mutation| match &mutation.change {
            EntityChange::DeleteRunChildren {
                run: known,
                action_ids,
                updated_seq,
            } if *known == run.id => Some((action_ids, *updated_seq)),
            _ => None,
        })
        .unwrap();
    assert_eq!(cascade.0.as_slice(), &[run.actions[0].id]);
    assert_eq!(cascade.1, seq(9));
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
    let mutations = EntityMaterializer::mutations(&overlay.into_delta(), &base, &scopes).unwrap();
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
        insert_entity(&mut connection, "run_step", &format!("[\"{run}\",0]")).await;
        insert_entity(&mut connection, "run_step", &format!("[\"{run}\",1]")).await;
    }
    insert_entity(&mut connection, "run_step", "[\"decoy\",0]").await;
    insert_entity(&mut connection, "run_reply", "[\"run-a\",0]").await;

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

    super::sqlite::delete_entities_by_run_prefix(&mut connection, EntityKindName::RunStep, &runs)
        .await
        .unwrap();
    let remaining = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM space_entities")
        .fetch_one(&mut connection)
        .await
        .unwrap();
    assert_eq!(remaining, 2, "only the decoy rows survive");
    let decoy_kind: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE kind = 'run_step'")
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
         SELECT 'run_step', '[\"scope-' || x || '\",0]', 1, '{}', 1 FROM n",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 500) \
         INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         SELECT 'run_step', '[\"other-' || x || '\",0]', 1, '{}', 1 FROM n",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 500) \
         INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         SELECT 'run_reply', '[\"scope-' || x || '\",0]', 1, '{}', 1 FROM n",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    let runs = (1..=1000)
        .map(|index| format!("scope-{index}"))
        .collect::<Vec<_>>();
    super::sqlite::delete_entities_by_run_prefix(&mut connection, EntityKindName::RunStep, &runs)
        .await
        .unwrap();
    let scoped: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities \
         WHERE kind = 'run_step' AND entity_id LIKE '[\"scope-%'",
    )
    .fetch_one(&mut connection)
    .await
    .unwrap();
    assert_eq!(scoped, 0, "every chunked range is removed");
    let other_kind: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE kind = 'run_reply'")
            .fetch_one(&mut connection)
            .await
            .unwrap();
    assert_eq!(other_kind, 500, "another kind is untouched");
    let decoys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_entities \
         WHERE kind = 'run_step' AND entity_id LIKE '[\"other-%'",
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

    let error = EntityMaterializer::mutations(&overlay.into_delta(), &base, &[]).unwrap_err();
    assert!(matches!(
        error,
        super::materialize::EntityMaterializeError::Duplicate { .. }
    ));
}

#[test]
fn materializer_retains_only_pending_or_active_referenced_cards() {
    let run = run(Id::new());
    let card = approval(Id::new(), run.id);
    let mut base = State::default();
    let mut active = run.clone();
    active.status = RunStatus::Waiting;
    active.approval = Some(card.approval);
    base.runs.insert(run.id, active);
    base.approvals.push(card.clone());

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(10));
    run_mut(&mut overlay, run.id).status = RunStatus::Succeeded;
    run_mut(&mut overlay, run.id).approval = None;
    overlay.approval_mut(&card.approval).unwrap().handoff = true;
    overlay.commit_event();
    let mutations =
        EntityMaterializer::mutations(&overlay.clone().into_delta(), &base, &[]).unwrap();
    assert!(matches!(
        find(
            &mutations,
            EntityKindName::Approval,
            &card.approval.to_string()
        )
        .change,
        EntityChange::Upsert { .. }
    ));

    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(11));
    run_mut(&mut overlay, run.id).status = RunStatus::Succeeded;
    run_mut(&mut overlay, run.id).approval = None;
    overlay.approval_mut(&card.approval).unwrap().decided = Some(true);
    overlay.commit_event();
    let mutations = EntityMaterializer::mutations(&overlay.into_delta(), &base, &[]).unwrap();
    assert!(matches!(
        find(&mutations, EntityKindName::Approval, &card.approval.to_string()).change,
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
    let error = EntityMaterializer::mutations(&overlay.into_delta(), &base, &[]).unwrap_err();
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
    let mutations = EntityMaterializer::mutations(&overlay.into_delta(), &base, &[]).unwrap();
    assert!(mutations.iter().any(|mutation| {
        mutation.kind == EntityKindName::Group
            && matches!(mutation.change, EntityChange::Delete { .. })
    }));
    assert!(!mutations.iter().any(|mutation| {
        mutation.kind == EntityKindName::Task || mutation.kind == EntityKindName::ActiveRun
    }));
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
                | EntityChange::DeleteRunScope { .. } => None,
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
fn incremental_action_finished_and_run_step_emit_only_dirty_children_with_full_rebuild_parity() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run_id = Id::new();

    let make_event = |kind, author, acting: Option<Id>, data, at_seq: i64| Event {
        seq: seq(at_seq),
        kind,
        version: KIND_VERSION,
        at: Timestamp::UNIX_EPOCH,
        author,
        acting,
        command: Some(Id::new()),
        data,
    };

    let mut events = vec![
        make_event(
            EventKind::UserJoined,
            Author::User(owner),
            None,
            json!({"display_name":"Owner","is_admin":true}),
            1,
        ),
        make_event(
            EventKind::ComputerCreated,
            Author::User(owner),
            None,
            json!({"computer":computer,"owner":owner,"kind":"local","workspace":"/tmp"}),
            2,
        ),
        make_event(
            EventKind::BotCreated,
            Author::User(owner),
            None,
            json!({"bot":bot,"owner":owner,"name":"Bot","computer":computer,"chat":chat}),
            3,
        ),
        make_event(
            EventKind::ChatCreated,
            Author::User(owner),
            None,
            json!({"chat":chat,"owner":owner,"bot":bot}),
            4,
        ),
        make_event(
            EventKind::MessageAdded,
            Author::User(owner),
            None,
            json!({"message":message,"chat":chat,"text":"work"}),
            5,
        ),
        make_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            Some(owner),
            json!({"run":run_id,"chat":chat,"bot":bot,"command":run_id,"message":message}),
            6,
        ),
        make_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            Some(owner),
            json!({"run":run_id,"chat":chat,"bot":bot,"command":run_id,"message":message}),
            7,
        ),
    ];

    let mut next_seq = 8_i64;
    for index in 0..20_u32 {
        let action_id = Id::new();
        let step = (index / 10) + 1;
        events.push(make_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_id,
                "step": step,
                "tool": "shell",
                "arguments": {"command": format!("echo {index}")},
            }),
            next_seq,
        ));
        next_seq += 1;
        events.push(make_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_id,
                "step": step,
                "tool": "shell",
                "status": "succeeded",
                "output": format!("out {index}"),
            }),
            next_seq,
        ));
        next_seq += 1;
        if index == 9 || index == 19 {
            events.push(make_event(
                EventKind::RunStep,
                Author::Bot(bot),
                Some(owner),
                json!({"run": run_id, "step": step, "tool_calls": 10}),
                next_seq,
            ));
            next_seq += 1;
        }
    }

    // Add a 21st action + finish + step 3 to measure dirty mutation counts.
    let action_21 = Id::new();
    let start_21_seq = next_seq;
    events.push(make_event(
        EventKind::ActionStarted,
        Author::Bot(bot),
        Some(owner),
        json!({
            "run": run_id,
            "action": action_21,
            "step": 3,
            "tool": "shell",
            "arguments": {"command": "echo 20"},
        }),
        next_seq,
    ));
    next_seq += 1;
    let finish_21_seq = next_seq;
    events.push(make_event(
        EventKind::ActionFinished,
        Author::Bot(bot),
        Some(owner),
        json!({
            "run": run_id,
            "action": action_21,
            "step": 3,
            "tool": "shell",
            "status": "succeeded",
            "output": "out 20",
        }),
        next_seq,
    ));
    next_seq += 1;
    let step_3_seq = next_seq;
    events.push(make_event(
        EventKind::RunStep,
        Author::Bot(bot),
        Some(owner),
        json!({"run": run_id, "step": 3, "tool_calls": 1}),
        next_seq,
    ));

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
                | EntityChange::DeleteRunScope { .. } => None,
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };

    let base = State::default();
    let wakeup = WakeupState::from_state(&base).unwrap();
    let full_batch = CommitPlan::build(
        &base,
        Seq::ZERO,
        events.clone(),
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    let full_rows = rows(full_batch.entity_mutations());

    let mut state = base;
    let mut wakeup = wakeup;
    let mut cursor = Seq::ZERO;
    let mut incremental = std::collections::BTreeMap::new();
    for ev in events {
        let plan = CommitPlan::build(
            &state,
            cursor,
            vec![ev.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let action_upserts = plan
            .entity_mutations()
            .iter()
            .filter(|m| m.kind == EntityKindName::RunAction)
            .count();
        let step_upserts = plan
            .entity_mutations()
            .iter()
            .filter(|m| m.kind == EntityKindName::RunStep)
            .count();
        if ev.seq == seq(start_21_seq) {
            assert_eq!(action_upserts, 1, "ActionStarted emits only the new action");
            assert_eq!(step_upserts, 0, "ActionStarted emits no unchanged steps");
        } else if ev.seq == seq(finish_21_seq) {
            assert_eq!(
                action_upserts, 1,
                "ActionFinished on a Run with 20 prior actions emits 1 RunAction upsert, not 21"
            );
            assert_eq!(step_upserts, 0, "ActionFinished emits no unchanged steps");
        } else if ev.seq == seq(step_3_seq) {
            assert_eq!(step_upserts, 1, "RunStep emits only the new step");
            assert_eq!(action_upserts, 0, "RunStep emits no unchanged actions");
        }
        incremental.extend(rows(plan.entity_mutations()));
        let previous = cursor;
        cursor = ev.seq;
        plan.apply(previous, &mut state, &mut wakeup).unwrap();
    }
    assert_eq!(
        incremental, full_rows,
        "incremental dirty child materialization matches full-rebuild parity including updated_seq"
    );
}

fn apply_entity_mutations(
    table: &mut std::collections::BTreeMap<(EntityKindName, String), (u16, String, Seq)>,
    mutations: &[EntityMutation],
) {
    for mutation in mutations {
        match &mutation.change {
            EntityChange::Upsert {
                data_json,
                updated_seq,
            } => {
                table.insert(
                    (mutation.kind, mutation.entity_id.clone()),
                    (mutation.dto_version, data_json.clone(), *updated_seq),
                );
            }
            EntityChange::Delete { .. } => {
                table.remove(&(mutation.kind, mutation.entity_id.clone()));
            }
            EntityChange::DeleteRunChildren {
                run, action_ids, ..
            } => {
                let prefix = format!("[{:?},", run.to_string());
                table.retain(|(kind, entity_id), _| {
                    if matches!(
                        kind,
                        EntityKindName::RunStep
                            | EntityKindName::RunReply
                            | EntityKindName::RunSteer
                            | EntityKindName::RunAnswer
                            | EntityKindName::ReplySeq
                            | EntityKindName::WaitSkip
                    ) && entity_id.starts_with(&prefix)
                    {
                        return false;
                    }
                    if *kind == EntityKindName::RunAction
                        && action_ids.iter().any(|id| id.to_string() == *entity_id)
                    {
                        return false;
                    }
                    true
                });
            }
            EntityChange::DeleteRunScope { .. } => {
                panic!("unexpected DeleteRunScope in active-run child test");
            }
        }
    }
}

#[test]
fn duplicate_step_index_retains_latest_step_across_later_run_mutations_with_rebuild_parity() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run_id = Id::new();
    let action_id = Id::new();

    let make_event = |kind, author, acting: Option<Id>, data, at_seq: i64| Event {
        seq: seq(at_seq),
        kind,
        version: KIND_VERSION,
        at: Timestamp::UNIX_EPOCH,
        author,
        acting,
        command: Some(Id::new()),
        data,
    };

    let events = vec![
        make_event(
            EventKind::UserJoined,
            Author::User(owner),
            None,
            json!({"display_name":"Owner","is_admin":true}),
            1,
        ),
        make_event(
            EventKind::ComputerCreated,
            Author::User(owner),
            None,
            json!({"computer":computer,"owner":owner,"kind":"local","workspace":"/tmp"}),
            2,
        ),
        make_event(
            EventKind::BotCreated,
            Author::User(owner),
            None,
            json!({"bot":bot,"owner":owner,"name":"Bot","computer":computer,"chat":chat}),
            3,
        ),
        make_event(
            EventKind::ChatCreated,
            Author::User(owner),
            None,
            json!({"chat":chat,"owner":owner,"bot":bot}),
            4,
        ),
        make_event(
            EventKind::MessageAdded,
            Author::User(owner),
            None,
            json!({"message":message,"chat":chat,"text":"work"}),
            5,
        ),
        make_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            Some(owner),
            json!({"run":run_id,"chat":chat,"bot":bot,"command":run_id,"message":message}),
            6,
        ),
        make_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            Some(owner),
            json!({"run":run_id,"chat":chat,"bot":bot,"command":run_id,"message":message}),
            7,
        ),
        // Two RunStep events sharing step.index = 1 (older tool_calls=2, newer tool_calls=5).
        make_event(
            EventKind::RunStep,
            Author::Bot(bot),
            Some(owner),
            json!({"run": run_id, "step": 1, "tool_calls": 2}),
            8,
        ),
        make_event(
            EventKind::RunStep,
            Author::Bot(bot),
            Some(owner),
            json!({"run": run_id, "step": 1, "tool_calls": 5}),
            9,
        ),
        // Follow-up Run mutation must NOT revert step 1 back to the earlier duplicate.
        make_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_id,
                "step": 2,
                "tool": "shell",
                "arguments": {"command": "echo hi"},
            }),
            10,
        ),
        make_event(
            EventKind::RunStep,
            Author::Bot(bot),
            Some(owner),
            json!({"run": run_id, "step": 2, "tool_calls": 1}),
            11,
        ),
    ];

    let base = State::default();
    let wakeup = WakeupState::from_state(&base).unwrap();
    let full_batch = CommitPlan::build(
        &base,
        Seq::ZERO,
        events.clone(),
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    let mut full_rows = std::collections::BTreeMap::new();
    apply_entity_mutations(&mut full_rows, full_batch.entity_mutations());

    let mut state = base;
    let mut wakeup = wakeup;
    let mut cursor = Seq::ZERO;
    let mut incremental = std::collections::BTreeMap::new();
    for ev in events {
        let plan = CommitPlan::build(
            &state,
            cursor,
            vec![ev.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let step_upserts = plan
            .entity_mutations()
            .iter()
            .filter(|m| m.kind == EntityKindName::RunStep)
            .count();
        if ev.seq == seq(9) {
            assert_eq!(
                step_upserts, 1,
                "duplicate step index emits only latest step"
            );
        } else if ev.seq == seq(10) {
            assert_eq!(
                step_upserts, 0,
                "later Run mutation must not re-emit or revert duplicate step.index"
            );
        }
        apply_entity_mutations(&mut incremental, plan.entity_mutations());
        let previous = cursor;
        cursor = ev.seq;
        plan.apply(previous, &mut state, &mut wakeup).unwrap();
    }

    let step_1_key = (
        EntityKindName::RunStep,
        tuple_json(&[json!(run_id), json!(1)]),
    );
    let (_, step_1_json, step_1_seq) = incremental
        .get(&step_1_key)
        .expect("step 1 must remain present");
    let step_1: serde_json::Value = serde_json::from_str(step_1_json).unwrap();
    assert_eq!(step_1["tool_calls"], 5, "step 1 must retain latest value");
    assert_eq!(*step_1_seq, seq(9));
    assert_eq!(
        incremental, full_rows,
        "duplicate step index matches full-rebuild parity including updated_seq"
    );
}

#[test]
fn late_terminal_revival_re_emits_all_run_steps_and_actions_with_rebuild_parity() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run_id = Id::new();
    let action_1 = Id::new();
    let action_2 = Id::new();
    let action_3 = Id::new();
    let approval_id = Id::new();

    let make_event = |kind, author, acting: Option<Id>, data, at_seq: i64| Event {
        seq: seq(at_seq),
        kind,
        version: KIND_VERSION,
        at: Timestamp::UNIX_EPOCH,
        author,
        acting,
        command: Some(Id::new()),
        data,
    };

    let events = vec![
        make_event(
            EventKind::UserJoined,
            Author::User(owner),
            None,
            json!({"display_name":"Owner","is_admin":true}),
            1,
        ),
        make_event(
            EventKind::ComputerCreated,
            Author::User(owner),
            None,
            json!({"computer":computer,"owner":owner,"kind":"local","workspace":"/tmp"}),
            2,
        ),
        make_event(
            EventKind::BotCreated,
            Author::User(owner),
            None,
            json!({"bot":bot,"owner":owner,"name":"Bot","computer":computer,"chat":chat}),
            3,
        ),
        make_event(
            EventKind::ChatCreated,
            Author::User(owner),
            None,
            json!({"chat":chat,"owner":owner,"bot":bot}),
            4,
        ),
        make_event(
            EventKind::MessageAdded,
            Author::User(owner),
            None,
            json!({"message":message,"chat":chat,"text":"work"}),
            5,
        ),
        make_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            Some(owner),
            json!({"run":run_id,"chat":chat,"bot":bot,"command":run_id,"message":message}),
            6,
        ),
        make_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            Some(owner),
            json!({"run":run_id,"chat":chat,"bot":bot,"command":run_id,"message":message}),
            7,
        ),
        make_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_1,
                "step": 1,
                "tool": "shell",
                "arguments": {"command": "echo 1"},
            }),
            8,
        ),
        make_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_1,
                "step": 1,
                "tool": "shell",
                "status": "succeeded",
                "output": "1",
            }),
            9,
        ),
        make_event(
            EventKind::RunStep,
            Author::Bot(bot),
            Some(owner),
            json!({"run": run_id, "step": 1, "tool_calls": 1}),
            10,
        ),
        make_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_2,
                "step": 2,
                "tool": "shell",
                "arguments": {"command": "echo 2"},
            }),
            11,
        ),
        make_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_2,
                "step": 2,
                "tool": "shell",
                "status": "succeeded",
                "output": "2",
            }),
            12,
        ),
        make_event(
            EventKind::RunStep,
            Author::Bot(bot),
            Some(owner),
            json!({"run": run_id, "step": 2, "tool_calls": 1}),
            13,
        ),
        make_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            Some(owner),
            json!({
                "approval": approval_id,
                "run": run_id,
                "bot": bot,
                "computer": computer,
                "chat": chat,
                "acting": owner,
                "action": Id::new(),
                "index": 0,
                "step": 3,
                "call": "call-1",
                "tool": "shell",
                "arguments": {"command": "true"},
                "summary": "shell: true",
                "reason": "rule",
                "rule": null,
                "lasting_scope": null,
                "cautions": ["not_undoable"],
            }),
            14,
        ),
        // Terminal finish cascades away ActiveRun and all RunStep/RunAction rows.
        make_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            Some(owner),
            json!({"run": run_id, "status": "cancelled"}),
            15,
        ),
        // Late ApprovalDecided(allow=true) revives the terminal Run to Running.
        make_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            Some(owner),
            json!({
                "approval": approval_id,
                "run": run_id,
                "allow": true,
                "lasting": false,
                "user": owner,
            }),
            16,
        ),
        // A follow-up action after revival again diffs incrementally (1 action, 0 steps).
        make_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            Some(owner),
            json!({
                "run": run_id,
                "action": action_3,
                "step": 3,
                "tool": "shell",
                "arguments": {"command": "echo 3"},
            }),
            17,
        ),
    ];

    let base = State::default();
    let wakeup = WakeupState::from_state(&base).unwrap();
    let full_batch = CommitPlan::build(
        &base,
        Seq::ZERO,
        events.clone(),
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    let mut full_rows = std::collections::BTreeMap::new();
    apply_entity_mutations(&mut full_rows, full_batch.entity_mutations());

    let mut state = base;
    let mut wakeup = wakeup;
    let mut cursor = Seq::ZERO;
    let mut incremental = std::collections::BTreeMap::new();
    for ev in events {
        let plan = CommitPlan::build(
            &state,
            cursor,
            vec![ev.clone()],
            &wakeup,
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let step_upserts = plan
            .entity_mutations()
            .iter()
            .filter(|m| {
                m.kind == EntityKindName::RunStep && matches!(m.change, EntityChange::Upsert { .. })
            })
            .count();
        let action_upserts = plan
            .entity_mutations()
            .iter()
            .filter(|m| {
                m.kind == EntityKindName::RunAction
                    && matches!(m.change, EntityChange::Upsert { .. })
            })
            .count();
        apply_entity_mutations(&mut incremental, plan.entity_mutations());
        if ev.seq == seq(15) {
            assert!(
                !incremental.keys().any(|(kind, _)| matches!(
                    kind,
                    EntityKindName::RunStep | EntityKindName::RunAction
                )),
                "RunFinished must cascade away all RunStep and RunAction rows"
            );
        } else if ev.seq == seq(16) {
            assert_eq!(step_upserts, 2, "revival must re-emit every prior RunStep");
            assert_eq!(
                action_upserts, 2,
                "revival must re-emit every prior RunAction"
            );
        } else if ev.seq == seq(17) {
            assert_eq!(step_upserts, 0, "post-revival ActionStarted emits 0 steps");
            assert_eq!(
                action_upserts, 1,
                "post-revival ActionStarted emits only the new action"
            );
        }
        let previous = cursor;
        cursor = ev.seq;
        plan.apply(previous, &mut state, &mut wakeup).unwrap();
    }

    assert_eq!(
        incremental, full_rows,
        "late terminal revival matches full-rebuild parity including updated_seq"
    );
}
