use neha::id::Id;
use neha::record::{
    ActionStatus, ApprovalReason, Author, BotAccess, ComputerSharing, Event, EventKind,
    KIND_VERSION, McpScope, RunOrigin, RunReply, RunStatus, RunWaitReason, SkippedCall,
    StandingSchedule, StandingTrigger,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::{Value, json};

use crate::commit::CommitPlan;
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
        seq: seq(1),
        started: Some(seq(2)),
        started_at: Some(Timestamp::UNIX_EPOCH),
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
fn entity_dto_preserves_all_23_wire_skips_and_rejects_bad_identity() {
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
            EntityPayload::ActiveRun(active),
        ),
        (
            EntityKindName::Approval,
            approval_dto.approval.to_string(),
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
    assert_eq!(checked, 23);

    let id = Id::new();
    let payload = EntityPayload::User(UserDto::from(&user(id)));
    assert!(payload.encode(&Id::new().to_string()).is_err());
    let encoded = payload.encode(&id.to_string()).unwrap();
    assert!(EntityPayload::decode(EntityKindName::User, &id.to_string(), 2, &encoded).is_err());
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
    let mutations = EntityMaterializer::mutations(&delta, &base).unwrap();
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
    let mutations = EntityMaterializer::mutations(&delta, &base).unwrap();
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
fn materializer_expands_active_runs_and_cascades_finished_children() {
    let run = run(Id::new());
    let mut base = State::default();
    base.runs.insert(run.id, run.clone());
    let mut overlay = OverlayState::new(&base, ReadSet::all());
    overlay.begin_event(seq(8));
    run_mut(&mut overlay, run.id).status = RunStatus::Running;
    overlay.reply_entry(run.id).push(RunReply {
        run: run.id,
        step: 1,
        consumed_steers: Vec::new(),
        content: Some("hello".to_owned()),
        calls: Vec::new(),
        usage: None,
        decision: None,
    });
    overlay.insert_vault_answer((run.id, 1, "call-1".to_owned()), "secret".to_owned());
    overlay.insert_reply_seq((run.id, 1), seq(8));
    overlay.insert_wait_skip(run.id, run.steps[0].skipped.clone());
    overlay.commit_event();
    let delta = overlay.into_delta();
    let mutations = EntityMaterializer::mutations(&delta, &base).unwrap();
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
    let mutations = EntityMaterializer::mutations(&delta, &base).unwrap();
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
    let mutations = EntityMaterializer::mutations(&overlay.clone().into_delta(), &base).unwrap();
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
    let mutations = EntityMaterializer::mutations(&overlay.into_delta(), &base).unwrap();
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
    let error = EntityMaterializer::mutations(&overlay.into_delta(), &base).unwrap_err();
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
    let mutations = EntityMaterializer::mutations(&overlay.into_delta(), &base).unwrap();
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
                EntityChange::Delete { .. } | EntityChange::DeleteRunChildren { .. } => None,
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
