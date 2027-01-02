//! Direct State and OverlayState equivalence at the reducer boundary.

use neha::record::{PageAccess, QuestionInput, RunStatus, TaskState};

use super::*;
use crate::commit::{CommitPlan, CommitPlanError};
use crate::state::ColdAccess;
use crate::state::access::StateCollections;
use crate::state::{PageAcl, QuestionView, TaskView, WakeupState};

fn first_difference<'a>(
    left: &'a serde_json::Value,
    right: &'a serde_json::Value,
    path: &str,
) -> Option<(&'a serde_json::Value, &'a serde_json::Value, String)> {
    if left == right {
        return None;
    }
    match (left, right) {
        (serde_json::Value::Object(left), serde_json::Value::Object(right)) => {
            for key in left.keys().chain(right.keys()) {
                let next = format!("{path}.{key}");
                match (left.get(key), right.get(key)) {
                    (Some(left), Some(right)) => {
                        if let Some(difference) = first_difference(left, right, &next) {
                            return Some(difference);
                        }
                    }
                    (Some(left), None) => return Some((left, &serde_json::Value::Null, next)),
                    (None, Some(right)) => return Some((&serde_json::Value::Null, right, next)),
                    (None, None) => {}
                }
            }
            None
        }
        (serde_json::Value::Array(left), serde_json::Value::Array(right)) => {
            for index in 0..left.len().max(right.len()) {
                let next = format!("{path}[{index}]");
                match (left.get(index), right.get(index)) {
                    (Some(left), Some(right)) => {
                        if let Some(difference) = first_difference(left, right, &next) {
                            return Some(difference);
                        }
                    }
                    (Some(left), None) => return Some((left, &serde_json::Value::Null, next)),
                    (None, Some(right)) => return Some((&serde_json::Value::Null, right, next)),
                    (None, None) => {}
                }
            }
            None
        }
        _ => Some((left, right, path.to_owned())),
    }
}

fn apply_both(
    direct: &mut State,
    overlay: &mut OverlayState<'_>,
    event: &Event,
) -> Result<(), String> {
    let direct_before = direct.clone();
    let base_before = overlay.base().clone();
    let overlay_before = overlay.materialize();
    let direct_result = apply_event::<State, crate::state::ColdStore>(
        direct,
        &mut crate::state::ColdStore::complete(),
        event,
    );
    let overlay_result = apply_event::<OverlayState<'_>, crate::state::ColdStore>(
        overlay,
        &mut crate::state::ColdStore::complete(),
        event,
    );
    assert_eq!(
        direct_result,
        overlay_result,
        "different result for {} at {}",
        event.kind.as_str(),
        event.seq
    );
    assert_eq!(overlay.base(), &base_before, "the immutable base changed");
    let wakeup =
        WakeupState::from_state(&direct_before, &crate::state::ColdStore::complete()).unwrap();
    let base_seq = Seq::from_i64(event.seq.as_i64().checked_sub(1).unwrap()).unwrap();
    match CommitPlan::build(
        &direct_before,
        base_seq,
        vec![event.clone()],
        &wakeup,
        event.at,
    ) {
        Ok(plan) => {
            assert!(
                direct_result.is_ok(),
                "CommitPlan accepted {} at {} that the reducer rejected: {direct_result:?}",
                event.kind.as_str(),
                event.seq
            );
            let mut planned = direct_before.clone();
            let mut planned_wakeup = wakeup;
            assert_state_eq_ignoring_ephemeral_with_message(
                &plan.state_delta().materialize(&direct_before),
                direct,
                format_args!(
                    "CommitPlan delta differs after {} at {}",
                    event.kind.as_str(),
                    event.seq
                ),
            );
            plan.apply(base_seq, &mut planned, &mut planned_wakeup)
                .unwrap();
            assert_state_eq_ignoring_ephemeral_with_message(
                &planned,
                direct,
                format_args!(
                    "CommitPlan differs after {} at {}",
                    event.kind.as_str(),
                    event.seq
                ),
            );
            assert_eq!(
                planned_wakeup.next_wakeup_at(&planned, event.at),
                crate::state::schedule::next_wakeup_at(direct, event.at),
                "CommitPlan wakeup differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
        }
        Err(error) => {
            if matches!(
                &error,
                CommitPlanError::Projection { message }
                    if message.contains("duplicate projection primary key")
            ) {
                assert!(overlay_result.is_ok());
            } else {
                assert!(
                    direct_result.is_err(),
                    "CommitPlan rejected {} at {}: {error:?}",
                    event.kind.as_str(),
                    event.seq
                );
                assert_eq!(direct_result, overlay_result);
                match error {
                    CommitPlanError::Event { message, .. } => {
                        assert_eq!(message, *direct_result.as_ref().unwrap_err());
                    }
                    other => panic!("unexpected plan rejection: {other:?}"),
                }
            }
        }
    }
    if overlay_result.is_ok() {
        let delta = overlay.clone().into_delta();
        assert_state_eq_ignoring_ephemeral_with_message(
            &delta.materialize(overlay.base()),
            direct,
            format_args!(
                "StateDelta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            ),
        );
        let materialized = overlay.materialize();
        let direct_comparable = state_without_ephemeral(direct);
        let materialized_comparable = state_without_ephemeral(&materialized);
        if direct_comparable != materialized_comparable {
            let left = serde_json::to_value(&direct_comparable).unwrap();
            let right = serde_json::to_value(&materialized_comparable).unwrap();
            if let Some((left, right, path)) = first_difference(&left, &right, "$") {
                panic!(
                    "different state after {} at {}: {path}: direct={left:?} overlay={right:?}",
                    event.kind.as_str(),
                    event.seq
                );
            }
            panic!(
                "different skipped state after {} at {}",
                event.kind.as_str(),
                event.seq
            );
        }
    } else {
        let delta = overlay.clone().into_delta();
        assert_state_eq_ignoring_ephemeral_with_message(
            &delta.materialize(overlay.base()),
            &overlay_before,
            format_args!("a rejected event leaked into StateDelta"),
        );
        assert_state_eq_ignoring_ephemeral_with_message(
            &overlay.materialize(),
            &overlay_before,
            format_args!("a rejected event left a partial overlay update"),
        );
        // Legacy direct application may already have mutated before its error.
        // Reset it to the last committed overlay state so later prefixes still
        // compare the same accepted record.
        *direct = overlay.materialize();
    }
    overlay_result
}

pub(super) fn apply_both_ok(direct: &mut State, overlay: &mut OverlayState<'_>, event: &Event) {
    let result = apply_both(direct, overlay, event);
    assert!(
        result.is_ok(),
        "expected {} at {} to succeed, got {result:?}",
        event.kind.as_str(),
        event.seq
    );
}

/// Applies one event to direct [`ReplayState`] and to an [`OverlayState`] plus
/// its [`ColdStore`], asserting hot and cold projection parity and checking the
/// [`CommitPlan`] delta, apply, and wakeup paths agree.
fn apply_both_cold(
    direct: &mut ReplayState,
    overlay: &mut OverlayState<'_>,
    cold: &mut ColdStore,
    event: &Event,
) -> Result<(), String> {
    let direct_before = direct.clone();
    let base_before = overlay.base().clone();
    let overlay_before = overlay.materialize();
    let cold_before = cold.snapshot();
    let direct_result = direct.apply(event);
    let overlay_result = apply_event(overlay, cold, event);
    assert_eq!(
        direct_result,
        overlay_result,
        "different result for {} at {}",
        event.kind.as_str(),
        event.seq
    );
    assert_eq!(overlay.base(), &base_before, "the immutable base changed");
    let base_seq = Seq::from_i64(event.seq.as_i64().checked_sub(1).unwrap()).unwrap();
    let wakeup = WakeupState::from_state(direct_before.hot(), direct_before.cold()).unwrap();
    let cold_snapshot = direct_before.cold_snapshot();
    match CommitPlan::build_with_snapshot(
        direct_before.hot(),
        base_seq,
        vec![event.clone()],
        &wakeup,
        event.at,
        Some(cold_snapshot.clone()),
    ) {
        Ok(plan) => {
            assert!(
                direct_result.is_ok(),
                "CommitPlan accepted {} at {} that the reducer rejected: {direct_result:?}",
                event.kind.as_str(),
                event.seq
            );
            assert_state_eq_ignoring_ephemeral_with_message(
                &plan.state_delta().materialize(direct_before.hot()),
                direct.hot(),
                format_args!(
                    "CommitPlan hot delta differs after {} at {}",
                    event.kind.as_str(),
                    event.seq
                ),
            );
            let cold_delta = plan.cold_delta().clone();
            let mut planned_cold = cold_snapshot;
            cold_delta.apply_to(&mut planned_cold);
            planned_cold.watermark = event.seq;
            let direct_cold = direct.cold_snapshot();
            assert_eq!(
                planned_cold.memories,
                direct_cold.memories,
                "CommitPlan Memories delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.vault_requests,
                direct_cold.vault_requests,
                "CommitPlan VaultRequests delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.vault_uses,
                direct_cold.vault_uses,
                "CommitPlan vault uses delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.approvals,
                direct_cold.approvals,
                "CommitPlan Approvals delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.compactions,
                direct_cold.compactions,
                "CommitPlan Compactions delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.automation_firings,
                direct_cold.automation_firings,
                "CommitPlan AutomationFirings delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.messages,
                direct_cold.messages,
                "CommitPlan Messages delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.files,
                direct_cold.files,
                "CommitPlan Files delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.group_threads,
                direct_cold.group_threads,
                "CommitPlan GroupThreads delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.pages,
                direct_cold.pages,
                "CommitPlan Pages delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.page_acls,
                direct_cold.page_acls,
                "CommitPlan PageAcls delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            assert_eq!(
                planned_cold.tasks,
                direct_cold.tasks,
                "CommitPlan Tasks delta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
            let mut planned = direct_before.hot().clone();
            let mut planned_wakeup = wakeup;
            plan.apply(base_seq, &mut planned, &mut planned_wakeup)
                .unwrap();
            assert_state_eq_ignoring_ephemeral_with_message(
                &planned,
                direct.hot(),
                format_args!(
                    "CommitPlan differs after {} at {}",
                    event.kind.as_str(),
                    event.seq
                ),
            );
            let after_wakeup = WakeupState::from_state(direct.hot(), direct.cold()).unwrap();
            assert_eq!(
                planned_wakeup.next_wakeup_at(&planned, event.at),
                after_wakeup.next_wakeup_at(direct.hot(), event.at),
                "CommitPlan wakeup differs after {} at {}",
                event.kind.as_str(),
                event.seq
            );
        }
        Err(error) => {
            if matches!(
                &error,
                CommitPlanError::Projection { message }
                    if message.contains("duplicate projection primary key")
            ) {
                assert!(overlay_result.is_ok());
            } else {
                assert!(
                    direct_result.is_err(),
                    "CommitPlan rejected {} at {}: {error:?}",
                    event.kind.as_str(),
                    event.seq
                );
                assert_eq!(direct_result, overlay_result);
                match error {
                    CommitPlanError::Event { message, .. } => {
                        assert_eq!(message, *direct_result.as_ref().unwrap_err());
                    }
                    other => panic!("unexpected plan rejection: {other:?}"),
                }
            }
        }
    }
    if overlay_result.is_ok() {
        let delta = overlay.clone().into_delta();
        assert_state_eq_ignoring_ephemeral_with_message(
            &delta.materialize(overlay.base()),
            direct.hot(),
            format_args!(
                "StateDelta differs after {} at {}",
                event.kind.as_str(),
                event.seq
            ),
        );
        let materialized = overlay.materialize();
        assert_state_eq_ignoring_ephemeral_with_message(
            direct.hot(),
            &materialized,
            format_args!(
                "overlay hot state differs after {} at {}",
                event.kind.as_str(),
                event.seq
            ),
        );
        let overlay_cold = cold.snapshot();
        let direct_cold = direct.cold_snapshot();
        assert_eq!(
            overlay_cold.memories,
            direct_cold.memories,
            "ColdDelta Memories differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.vault_requests,
            direct_cold.vault_requests,
            "ColdDelta VaultRequests differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.vault_uses,
            direct_cold.vault_uses,
            "ColdDelta vault uses differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.approvals,
            direct_cold.approvals,
            "ColdDelta Approvals differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.compactions,
            direct_cold.compactions,
            "ColdDelta Compactions differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.automation_firings,
            direct_cold.automation_firings,
            "ColdDeltan AutomationFirings differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.messages,
            direct_cold.messages,
            "ColdDelta Messages differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.files,
            direct_cold.files,
            "ColdDelta Files differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.group_threads,
            direct_cold.group_threads,
            "ColdDelta GroupThreads differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.pages,
            direct_cold.pages,
            "ColdDelta Pages differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.page_acls,
            direct_cold.page_acls,
            "ColdDelta PageAcls differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.tasks,
            direct_cold.tasks,
            "ColdDelta Tasks differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
        assert_eq!(
            overlay_cold.bot_workspace_dir_reservations,
            direct_cold.bot_workspace_dir_reservations,
            "ColdDelta BotWorkspaceDirReservations differs after {} at {}",
            event.kind.as_str(),
            event.seq
        );
    } else {
        let delta = overlay.clone().into_delta();
        assert_state_eq_ignoring_ephemeral_with_message(
            &delta.materialize(overlay.base()),
            &overlay_before,
            format_args!("a rejected event leaked into StateDelta"),
        );
        assert_state_eq_ignoring_ephemeral_with_message(
            &overlay.materialize(),
            &overlay_before,
            format_args!("a rejected event left a partial overlay update"),
        );
        assert_eq!(
            cold.snapshot(),
            cold_before,
            "a rejected event leaked into ColdStore"
        );
        // Legacy direct application may mutate Hot state before its error; reset
        // both halves to the last committed overlay snapshot.
        *direct = ReplayState::from_snapshot(overlay.materialize(), cold_before);
    }
    overlay_result
}

pub(super) fn apply_both_cold_ok(
    direct: &mut ReplayState,
    overlay: &mut OverlayState<'_>,
    cold: &mut ColdStore,
    event: &Event,
) {
    let result = apply_both_cold(direct, overlay, cold, event);
    assert!(
        result.is_ok(),
        "expected {} at {} to succeed, got {result:?}",
        event.kind.as_str(),
        event.seq
    );
}

#[test]
fn run_activity_is_updated_by_the_shared_reducer_for_state_and_overlay() {
    let (mut base, owner, bot, chat) = vault_state();
    let run = Id::new();
    queue_run(&mut base, owner, bot, chat, run, 4);
    let mut started = acted_event(
        EventKind::RunStarted,
        Author::Bot(bot),
        owner,
        run_data(chat, bot, run),
        5,
    );
    started.at = Timestamp::from_microseconds(100).unwrap();
    base.apply(&started).unwrap();
    assert_eq!(
        base.run_activity.get(&run),
        Some(&Timestamp::from_microseconds(100).unwrap())
    );

    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    let mut step = acted_event(
        EventKind::RunStep,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": run, "step": 1, "tool_calls": 1}),
        6,
    );
    step.at = Timestamp::from_microseconds(200).unwrap();
    apply_both_ok(&mut direct, &mut overlay, &step);
    assert_eq!(
        direct.run_activity.get(&run),
        overlay.materialize().run_activity.get(&run)
    );
    assert_eq!(
        direct.run_activity.get(&run),
        Some(&Timestamp::from_microseconds(200).unwrap())
    );

    let mut finished = acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": run, "status": "failed", "error": "boom"}),
        7,
    );
    finished.at = Timestamp::from_microseconds(300).unwrap();
    apply_both_ok(&mut direct, &mut overlay, &finished);
    assert!(direct.run_activity.is_empty());
    assert!(overlay.materialize().run_activity.is_empty());
}

#[test]
fn cold_read_set_distinguishes_absent_from_unloaded_and_writes_copy_on_write() {
    let (state, owner, bot, chat) = vault_state();
    let mut base = state;
    let run = Id::new();
    queue_run(&mut base, owner, bot, chat, run, 4);
    let message = Id::new();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": message, "chat": chat, "text": "hello"}),
        5,
    ))
    .unwrap();
    let page = Id::new();
    base.apply(&acted_event(
        EventKind::PageCreated,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": "Report",
        }),
        6,
    ))
    .unwrap();
    let snapshot = base.cold_snapshot();

    let cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::default());
    assert!(matches!(cold.message(message, chat), Lookup::NotLoaded(_)));
    assert!(matches!(
        cold.message(Id::new(), chat),
        Lookup::NotLoaded(_)
    ));
    let cold = ColdStore::from_snapshot(
        snapshot.clone(),
        ReadSet::default().with_message(message, chat),
    );
    assert!(matches!(cold.message(message, chat), Lookup::Loaded(_)));
    assert!(matches!(
        cold.message(Id::new(), chat),
        Lookup::NotLoaded(_)
    ));

    let hot = base.hot().clone();
    let mut overlay = OverlayState::new(&hot);
    assert!(
        overlay.run(&run).is_some(),
        "Hot Runs need no batch read set"
    );
    let unloaded = ColdStore::from_snapshot(snapshot.clone(), ReadSet::default());
    assert!(matches!(unloaded.page(&page), Lookup::NotLoaded(_)));
    let loaded = ColdStore::from_snapshot(snapshot.clone(), ReadSet::default().with_page(page));
    assert!(matches!(loaded.page(&page), Lookup::Loaded(_)));

    overlay.user_mut(&owner).unwrap().display_name = "Changed".to_owned();
    overlay.set_automations_paused(true);
    overlay.push_user_order(Id::new());
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    cold.begin_event(Seq::from_i64(6).unwrap());
    cold.remove_messages_in_chats(
        &std::collections::HashSet::from([chat]),
        Seq::from_i64(6).unwrap(),
    );
    cold.commit_event();
    let mut patched = snapshot.clone();
    cold.into_delta().apply_to(&mut patched);
    assert_eq!(base.users[&owner].display_name, "Ada");
    assert!(!base.automations_paused);
    assert_eq!(snapshot.messages.len(), 1);
    assert!(patched.messages.is_empty());
    let materialized = overlay.materialize();
    assert_eq!(materialized.users[&owner].display_name, "Changed");
    assert!(materialized.automations_paused);
}

#[test]
fn cold_read_set_gates_page_acls_tasks_terminal_runs_and_historical_questions() {
    let (state, owner, bot, chat) = vault_state();
    let mut replay = state;
    let run = Id::new();
    queue_run(&mut replay, owner, bot, chat, run, 4);
    replay
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            5,
        ))
        .unwrap();
    let question = Id::new();
    let card = Id::new();
    replay
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "message": card,
                "chat": chat,
                "text": "Continue?",
                "run": run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"},
                },
            }),
            6,
        ))
        .unwrap();
    replay
        .apply(&acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "question": question,
                "message": card,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "question-call",
                "input": {"text": "Continue?"},
                "expires_at": null,
            }),
            7,
        ))
        .unwrap();
    replay
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "succeeded"}),
            8,
        ))
        .unwrap();

    let task = Id::new();
    let task_view = TaskView {
        task,
        group: chat,
        root_message: card,
        origin_message: None,
        external_taint: None,
        thread: card,
        title: None,
        owner,
        assignee: None,
        tags: Vec::new(),
        needs: Vec::new(),
        state: TaskState::Ready,
        active_run: Some(run),
        claimed_by: Some(bot),
        created: Timestamp::UNIX_EPOCH,
        changed_seq: Seq::from_i64(8).unwrap(),
        state_reason: None,
        state_history: None,
        archived_at: None,
        state_changed_at: None,
        work_plan_summary: None,
    };
    let page = Id::new();
    let acl = PageAcl {
        owner,
        access: PageAccess::OwnerOnly,
        source_chat: chat,
        bot,
        read_only: false,
    };
    let mut snapshot = replay.cold_snapshot();
    snapshot.tasks.insert(task, task_view.clone());
    snapshot.page_acls.insert(page, acl.clone());

    // A partial batch omits every one of these keys: each cold point read is
    // unloaded rather than silently absent.
    let cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::default());
    assert!(matches!(cold.page_acl(&page), Lookup::NotLoaded(_)));
    assert!(matches!(cold.task(&task), Lookup::NotLoaded(_)));
    assert!(matches!(cold.terminal_run(&run), Lookup::NotLoaded(_)));
    assert!(matches!(cold.question(&question), Lookup::NotLoaded(_)));
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::default());
    assert!(matches!(cold.task_mut(&task), Lookup::NotLoaded(_)));

    let mut read_set = ReadSet::default();
    read_set.insert_page_acl(page);
    read_set.insert_task(task);
    read_set.insert_terminal_run(run);
    read_set.insert_question(question);
    let mut loaded = ColdStore::from_snapshot(snapshot.clone(), read_set);
    assert!(matches!(loaded.page_acl(&page), Lookup::Loaded(_)));
    assert!(matches!(loaded.task(&task), Lookup::Loaded(_)));
    assert!(matches!(loaded.task_mut(&task), Lookup::Loaded(_)));
    assert!(matches!(loaded.terminal_run(&run), Lookup::Loaded(_)));
    assert!(matches!(loaded.question(&question), Lookup::Loaded(_)));

    // Writes in the current batch remain readable without a read-set entry.
    let mut written = ColdStore::from_snapshot(ColdSnapshot::default(), ReadSet::default());
    written.insert_page_acl(page, acl);
    written.insert_task(task, task_view);
    written.insert_terminal_run(run, snapshot.terminal_runs[&run].clone());
    written.insert_question(question, snapshot.questions[&question].clone());
    written.push_message(snapshot.messages.get_first(card, chat).unwrap().clone());
    assert!(matches!(written.page_acl(&page), Lookup::Loaded(_)));
    assert!(matches!(written.task(&task), Lookup::Loaded(_)));
    assert!(matches!(written.task_mut(&task), Lookup::Loaded(_)));
    assert!(matches!(written.terminal_run(&run), Lookup::Loaded(_)));
    assert!(matches!(written.question(&question), Lookup::Loaded(_)));
    assert!(matches!(written.message(card, chat), Lookup::Loaded(_)));
}

#[test]
fn a_rejected_event_rolls_back_overlay_but_preserves_legacy_direct_behavior() {
    let (mut direct, owner, bot, chat) = vault_state();
    let run = Id::new();
    queue_run(&mut direct, owner, bot, chat, run, 4);
    let missing = Id::new();
    direct.replies.insert(missing, Vec::new());
    let base = direct.clone();
    let overlay = OverlayState::new(&base);
    let event = acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": missing, "status": "succeeded"}),
        5,
    );
    let direct_result = apply_event::<State, crate::state::ColdStore>(
        &mut direct,
        &mut crate::state::ColdStore::complete(),
        &event,
    );
    assert!(direct_result.is_err());
    // The old reducer touches replay/token collections before checking the Run.
    assert_ne!(direct.hot(), overlay.base());
    let mut overlay = overlay;
    let overlay_result = apply_event::<OverlayState<'_>, crate::state::ColdStore>(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &event,
    );
    assert_eq!(direct_result, overlay_result);
    assert_eq!(overlay.materialize(), *overlay.base());
}

#[test]
fn every_event_kind_has_the_same_direct_and_overlay_outcome() {
    let base = State::default();
    let mut decode_errors = 0;
    let mut decode_successes = 0;
    let mut reducer_oks = 0;
    let mut reducer_errs = 0;
    for kind in EventKind::ALL {
        let event = event(*kind, Author::User(Id::new()), serde_json::json!({}), 1);
        if event.kind.decode(&event.data).is_err() {
            decode_errors += 1;
            let mut direct = base.clone();
            let mut overlay = OverlayState::new(&base);
            let direct_result = apply_event::<State, crate::state::ColdStore>(
                &mut direct,
                &mut crate::state::ColdStore::complete(),
                &event,
            );
            let overlay_result = apply_event::<OverlayState<'_>, crate::state::ColdStore>(
                &mut overlay,
                &mut crate::state::ColdStore::complete(),
                &event,
            );
            assert_eq!(direct_result, overlay_result);
            assert!(direct_result.is_err());
            let wakeup =
                WakeupState::from_state(&base, &crate::state::ColdStore::complete()).unwrap();
            assert_eq!(
                CommitPlan::build(&base, Seq::ZERO, vec![event.clone()], &wakeup, event.at,),
                Err(CommitPlanError::Event {
                    kind: event.kind,
                    seq: event.seq,
                    message: direct_result.unwrap_err(),
                })
            );
            assert_eq!(overlay.materialize(), base);
        } else {
            decode_successes += 1;
            let mut direct = base.clone();
            let mut overlay = OverlayState::new(&base);
            if apply_both(&mut direct, &mut overlay, &event).is_ok() {
                reducer_oks += 1;
            } else {
                reducer_errs += 1;
            }
        }
    }
    assert_eq!(
        decode_errors + decode_successes,
        EventKind::ALL.len(),
        "every kind is classified"
    );
    assert_eq!(
        reducer_oks + reducer_errs,
        decode_successes,
        "decode failures are not reducer coverage"
    );
    assert_eq!(
        decode_successes, 4,
        "only the empty invitation, review Model, Space, and Workspace limits payloads decode"
    );
    assert_eq!(reducer_oks, 1, "the decoded no-op succeeds");
    assert_eq!(
        reducer_errs, 3,
        "empty review Model, Space, and Space limits payloads reach the reducer and refuse an unknown User"
    );
    assert_eq!(decode_errors, EventKind::ALL.len() - 4);
}

#[test]
fn representative_success_prefixes_match_including_cascades() {
    let (base, owner, bot, chat) = vault_state();
    let mut base = base;
    let member = Id::new();
    a_user(&mut base, member, 1);
    let group = Id::new();
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        2,
    ))
    .unwrap();
    for (member, seq) in [(member, 3), (bot, 4)] {
        base.apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": if member == bot {
                    serde_json::json!({"kind": "bot", "id": bot})
                } else {
                    serde_json::json!({"kind": "user", "id": member})
                },
                "added_by": owner,
            }),
            seq,
        ))
        .unwrap();
    }
    let root = Id::new();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": root, "chat": group, "text": "root"}),
        5,
    ))
    .unwrap();
    let page = Id::new();
    base.apply(&acted_event(
        EventKind::PageCreated,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": "Report",
        }),
        6,
    ))
    .unwrap();
    let work = Id::new();
    base
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": owner,
                "name": "daily",
                "trigger": {"kind": "schedule", "at": Timestamp::from_microseconds(300_000_000).unwrap()},
                "prompt": "do it",
                "time_zone": "UTC",
            }),
            7,
        ))
        .unwrap();
    let run = Id::new();
    base.apply(&acted_event(
        EventKind::RunQueued,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
            "origin": "automation",
            "automation": work,
            "automation_scheduled_at": Timestamp::from_microseconds(300_000_000).unwrap(),
        }),
        8,
    ))
    .unwrap();
    base.apply(&acted_event(
        EventKind::AutomationFired,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "work": work,
            "scheduled_at": Timestamp::from_microseconds(300_000_000).unwrap(),
            "outcome": {"kind": "started", "run": run, "check": null},
        }),
        9,
    ))
    .unwrap();
    base.apply(&acted_event(
        EventKind::RunStarted,
        Author::Bot(bot),
        owner,
        run_data(chat, bot, run),
        10,
    ))
    .unwrap();
    let approval = Id::new();
    base.apply(&acted_event(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        owner,
        approval_requested(chat, bot, base.bots[&bot].computer, owner, run, approval),
        12,
    ))
    .unwrap();
    let task = Id::new();
    base.cold_mut().insert_task(
        task,
        TaskView {
            task,
            group,
            root_message: root,
            origin_message: None,
            external_taint: None,
            thread: root,
            title: None,
            owner,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            state: TaskState::Claimed,
            active_run: Some(run),
            claimed_by: Some(bot),
            created: Timestamp::from_microseconds(0).unwrap(),
            changed_seq: Seq::from_i64(0).unwrap(),
            state_reason: None,
            state_history: None,
            archived_at: None,
            state_changed_at: None,
            work_plan_summary: None,
        },
    );
    let question = Id::new();
    base.questions.insert(
        question,
        QuestionView {
            question,
            message: Id::new(),
            run,
            chat,
            bot,
            acting: owner,
            step: 1,
            index: 0,
            call: "question".to_owned(),
            input: QuestionInput {
                text: "Continue?".to_owned(),
                options: None,
                multi: None,
                fields: None,
                detail: None,
            },
            decision: None,
            answer: None,
            expired: false,
            closed: false,
            expires_at: None,
            seq: Seq::from_i64(13).unwrap(),
        },
    );
    base.runs.get_mut(&run).unwrap().question = Some(question);

    let mut snapshot = base.cold_snapshot();
    snapshot.watermark = Seq::from_i64(13).unwrap();
    let mut direct = ReplayState::from_snapshot(base.hot().clone(), snapshot.clone());
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(snapshot, ReadSet::all());
    let mut seq = 14;
    let mut events = Vec::new();
    events.push(acted_event(
        EventKind::ApprovalDecided,
        Author::User(owner),
        owner,
        approval_decided(run, approval, true, owner),
        seq,
    ));
    seq += 1;
    events.push(acted_event(
        EventKind::PageSaved,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "version": 1,
            "media_type": "text/html",
            "size": 5,
            "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        }),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::MessageAdded,
        Author::User(member),
        serde_json::json!({"message": Id::new(), "chat": group, "text": "reply", "reply_to": root}),
        seq,
    ));
    seq += 1;
    events.push(acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": run, "status": "failed", "error": "boom"}),
        seq,
    ));
    seq += 1;
    events.push(acted_event(
        EventKind::TaskStateChanged,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "task": task,
            "state": "failed",
            "run": null,
            "bot": null,
            "by": owner,
        }),
        seq,
    ));
    seq += 1;
    let mut former_members = vec![member, owner];
    former_members.sort_unstable();
    events.push(event(
        EventKind::GroupDeleted,
        Author::User(owner),
        serde_json::json!({
            "group": group,
            "deleted_by": owner,
            "members": former_members,
            "was_public": false,
        }),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::PageDeleted,
        Author::User(owner),
        serde_json::json!({
            "page": page,
            "access": {"kind": "owner_only"},
            "source_chat": chat,
        }),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::BotDeleted,
        Author::User(owner),
        serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
        seq,
    ));
    seq += 1;
    events.push(event(
        EventKind::UserRemoved,
        Author::User(member),
        serde_json::json!({"user": member, "owner": owner}),
        seq,
    ));
    for event in events {
        apply_both_cold_ok(&mut direct, &mut overlay, &mut cold, &event);
        if event.kind == EventKind::RunFinished {
            assert_eq!(direct.automation[&work].failures, 1);
        }
    }
    assert_eq!(direct.task(task).unwrap().state, TaskState::Failed);
    assert!(!direct.questions.contains_key(&question));
    assert!(direct.question(question).unwrap().closed);
    assert!(
        direct
            .cold_snapshot()
            .messages
            .iter()
            .any(|message| message.chat == group)
    );
}

#[test]
fn a_seeded_two_hundred_event_sequence_matches_at_every_prefix() {
    let (base, owner, bot, chat) = vault_state();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    let mut seed = 0x5eed_u64;
    for (index, seq) in (0..200).zip(4_i64..) {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let event = match index % 10 {
            0 => {
                let run = Id::new();
                acted_event(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            1 => {
                let run = direct
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Queued)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    owner,
                    run_data(chat, bot, run),
                    seq,
                )
            }
            2 => {
                let run = direct
                    .runs
                    .values()
                    .filter(|run| run.status == RunStatus::Running)
                    .max_by_key(|run| run.seq)
                    .unwrap()
                    .id;
                acted_event(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    owner,
                    run_finished(run, "succeeded"),
                    seq,
                )
            }
            3 => event(
                EventKind::NotificationMuted,
                Author::User(owner),
                serde_json::json!({
                    "user": owner,
                    "scope": {"kind": "space"},
                    "muted": seed & 1 == 0,
                }),
                seq,
            ),
            4 => event(
                EventKind::UserInFlightMode,
                Author::User(owner),
                serde_json::json!({"user": owner, "in_flight_mode": if seed & 1 == 0 {"steer"} else {"queue"}}),
                seq,
            ),
            5 => event(
                EventKind::UserPrimaryBotSet,
                Author::User(owner),
                serde_json::json!({"user": owner, "bot": bot}),
                seq,
            ),
            6 => event(
                EventKind::SpaceUpdated,
                Author::User(owner),
                serde_json::json!({
                    "welcome_bot": seed & 1 == 0,
                    "automations_paused": seed & 2 == 0,
                }),
                seq,
            ),
            _ => event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("message {index} {}", seed % 997),
                }),
                seq,
            ),
        };
        apply_both_ok(&mut direct, &mut overlay, &event);
    }
}

#[test]
fn entities_created_and_deleted_in_one_batch_match_at_every_prefix() {
    let (base, owner, _bot, _chat) = vault_state();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let page = Id::new();
    let group = Id::new();
    let mut snapshot = base.cold_snapshot();
    snapshot.watermark = Seq::from_i64(3).unwrap();
    let base = ReplayState::from_snapshot(base.hot().clone(), snapshot);
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    let events = [
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            4,
        ),
        event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Batch",
                "computer": computer,
                "chat": chat,
            }),
            5,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            6,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": message, "chat": chat, "text": "batch"}),
            7,
        ),
        acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": "Batch",
            }),
            8,
        ),
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Batch"}),
            9,
        ),
        event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            10,
        ),
        event(
            EventKind::PageDeleted,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "access": {"kind": "owner_only"},
                "source_chat": chat,
            }),
            11,
        ),
        event(
            EventKind::GroupDeleted,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "deleted_by": owner,
                "members": [owner],
                "was_public": false,
            }),
            12,
        ),
        event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            13,
        ),
        event(
            EventKind::ComputerDeleted,
            Author::User(owner),
            serde_json::json!({"computer": computer}),
            14,
        ),
    ];
    for event in events {
        apply_both_cold_ok(&mut direct, &mut overlay, &mut cold, &event);
    }
    assert!(!direct.bots.contains_key(&bot));
    assert!(!direct.computers.contains_key(&computer));
    assert!(direct.cold_snapshot().messages.is_empty());
    assert!(direct.cold_snapshot().pages.is_empty());
    assert!(direct.cold_snapshot().page_acls.is_empty());
    assert!(direct.groups.is_empty());
}

#[test]
fn additional_success_variants_match_between_state_and_overlay() {
    let (base, owner, bot, chat) = vault_state();
    let computer = base.bots[&bot].computer;
    let base = ReplayState::from_snapshot(
        base.hot().clone(),
        ColdSnapshot::new(Seq::from_i64(3).unwrap()),
    );
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::complete();
    let mut seq = 4;
    let mut events = Vec::new();
    let mut push = |kind, author, data| {
        let event = if matches!(author, Author::Bot(_))
            || matches!(
                kind,
                EventKind::RuleAdded | EventKind::RuleRemoved | EventKind::QuestionDecided
            ) {
            acted_event(kind, author, owner, data, seq)
        } else {
            event(kind, author, data, seq)
        };
        events.push(event);
        seq += 1;
    };

    let provider = Id::new();
    let model = Id::new();
    push(
        EventKind::ProviderAdded,
        Author::User(owner),
        serde_json::json!({
            "provider": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9000/v1",
            "models": [],
            "default_model": null,
        }),
    );
    push(
        EventKind::ProviderKeyReplaced,
        Author::User(owner),
        serde_json::json!({"provider": provider}),
    );
    push(
        EventKind::ProviderModelsUpdated,
        Author::User(owner),
        serde_json::json!({
            "provider": provider,
            "models": [legacy_model(model, "model", false, serde_json::json!([]), 1000)],
            "default_model": model,
        }),
    );
    push(
        EventKind::ProviderRemoved,
        Author::User(owner),
        serde_json::json!({"provider": provider}),
    );

    let rule = Id::new();
    push(
        EventKind::RuleAdded,
        Author::User(owner),
        serde_json::json!({
            "rule": rule,
            "bot": bot,
            "user": owner,
            "effect": "allow",
            "tool": "search",
        }),
    );
    push(
        EventKind::RuleRemoved,
        Author::User(owner),
        serde_json::json!({"rule": rule, "bot": bot, "user": owner}),
    );

    let skill = Id::new();
    let skill_data = |description: &str| {
        serde_json::json!({
            "skill": skill,
            "library": "space",
            "name": "weekly-report",
            "description": description,
            "body": "body",
            "scripts": [],
            "references": [],
            "assets": [],
        })
    };
    push(
        EventKind::SkillAdded,
        Author::User(owner),
        skill_data("one"),
    );
    push(
        EventKind::SkillUpdated,
        Author::User(owner),
        skill_data("two"),
    );
    push(
        EventKind::BotSkillEnabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "skill": skill}),
    );
    push(
        EventKind::BotSkillDisabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "skill": skill}),
    );
    push(
        EventKind::SkillRemoved,
        Author::User(owner),
        serde_json::json!({"skill": skill}),
    );

    let server = Id::new();
    push(
        EventKind::McpServerAdded,
        Author::User(owner),
        serde_json::json!({
            "server": server,
            "name": "docs",
            "url": "https://example.com/mcp",
            "scope": "space",
            "by": owner,
        }),
    );
    push(
        EventKind::McpServerUpdated,
        Author::User(owner),
        serde_json::json!({
            "server": server,
            "url": "https://example.com/new",
            "credential": false,
            "by": owner,
        }),
    );
    push(
        EventKind::BotMcpEnabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "server": server}),
    );
    push(
        EventKind::BotMcpDisabled,
        Author::User(owner),
        serde_json::json!({"bot": bot, "server": server}),
    );
    push(
        EventKind::McpServerRemoved,
        Author::User(owner),
        serde_json::json!({"server": server}),
    );

    let plugin = Id::new();
    let plugin_data = |version: &str| {
        serde_json::json!({
            "plugin": plugin,
            "name": "reports",
            "version": version,
            "digest": "a".repeat(64),
            "source": "https://example.com/reports",
            "servers": [],
            "skills": [],
        })
    };
    push(
        EventKind::PluginInstalled,
        Author::User(owner),
        plugin_data("1.0.0"),
    );
    push(
        EventKind::PluginUpdated,
        Author::User(owner),
        plugin_data("2.0.0"),
    );
    push(
        EventKind::PluginReported,
        Author::User(owner),
        serde_json::json!({"plugin": plugin, "skipped": []}),
    );
    push(
        EventKind::PluginDisabled,
        Author::User(owner),
        serde_json::json!({"plugin": plugin}),
    );
    push(
        EventKind::PluginEnabled,
        Author::User(owner),
        serde_json::json!({"plugin": plugin}),
    );
    push(
        EventKind::PluginRemoved,
        Author::User(owner),
        serde_json::json!({"plugin": plugin}),
    );

    let run = Id::new();
    push(
        EventKind::RunQueued,
        Author::Bot(bot),
        run_data(chat, bot, run),
    );
    push(
        EventKind::RunStarted,
        Author::Bot(bot),
        run_data(chat, bot, run),
    );
    let memory = Id::new();
    push(
        EventKind::MemoryAdded,
        Author::Bot(bot),
        memory_added(
            memory,
            bot,
            "note",
            "owner",
            None,
            bot,
            true,
            owner,
            "note",
            &[],
        ),
    );
    push(
        EventKind::MemoryAnswered,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "call": "memory", "answer": "ok"}),
    );
    push(
        EventKind::MemoryRemoved,
        Author::User(owner),
        serde_json::json!({"memory": memory}),
    );

    let entry = Id::new();
    push(
        EventKind::VaultSaved,
        Author::User(owner),
        vault_saved(entry, owner, "site", VaultBots::All, None, None),
    );
    push(
        EventKind::VaultUpdated,
        Author::User(owner),
        serde_json::json!({
            "entry": entry,
            "owner": owner,
            "label": "Updated",
            "hint": "hint",
            "bots": "all",
            "value_replaced": false,
        }),
    );
    push(
        EventKind::VaultUsed,
        Author::Bot(bot),
        serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
    );
    push(
        EventKind::VaultRemoved,
        Author::User(owner),
        serde_json::json!({"entry": entry}),
    );

    let work = Id::new();
    push(
        EventKind::AutomationAdded,
        Author::Bot(bot),
        serde_json::json!({
            "work": work,
            "bot": bot,
            "conversation": chat,
            "creator": owner,
            "name": "daily",
            "trigger": {"kind": "schedule", "every_seconds": 300},
            "prompt": "do it",
            "time_zone": "UTC",
        }),
    );
    push(
        EventKind::AutomationUpdated,
        Author::Bot(bot),
        serde_json::json!({"work": work, "name": "weekly"}),
    );
    push(
        EventKind::AutomationFingerprint,
        Author::Bot(bot),
        serde_json::json!({"work": work, "fingerprint": "a".repeat(64)}),
    );
    push(
        EventKind::AutomationAutoPaused,
        Author::Bot(bot),
        serde_json::json!({"work": work, "failures": 5}),
    );
    push(
        EventKind::AutomationRemoved,
        Author::Bot(bot),
        serde_json::json!({"work": work}),
    );

    let question = Id::new();
    let card_message = Id::new();
    push(
        EventKind::MessageAdded,
        Author::Bot(bot),
        serde_json::json!({
            "message": card_message,
            "chat": chat,
            "text": "Continue?",
            "run": run,
            "card": {"kind": "question", "question": question, "input": {"text": "Continue?"}},
        }),
    );
    push(
        EventKind::QuestionRequested,
        Author::Bot(bot),
        serde_json::json!({
            "question": question,
            "message": card_message,
            "run": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "step": 1,
            "index": 0,
            "call": "question",
            "input": {"text": "Continue?"},
            "expires_at": null,
        }),
    );
    let answer = Id::new();
    push(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": answer, "chat": chat, "text": "yes", "run": run}),
    );
    push(
        EventKind::QuestionDecided,
        Author::User(owner),
        serde_json::json!({
            "question": question,
            "run": run,
            "user": owner,
            "message": answer,
            "decision": {"kind": "answered", "text": "yes"},
        }),
    );

    push(
        EventKind::BotUpdated,
        Author::User(owner),
        serde_json::json!({"bot": bot, "manage_bots": true}),
    );
    push(
        EventKind::BotRenamed,
        Author::User(owner),
        serde_json::json!({"bot": bot, "name": "Renamed"}),
    );
    push(
        EventKind::BotAccessChanged,
        Author::User(owner),
        serde_json::json!({"bot": bot, "access": {"kind": "owner_only"}}),
    );
    push(
        EventKind::ComputerUpdated,
        Author::User(owner),
        serde_json::json!({"computer": computer, "sharing": "shared"}),
    );
    push(
        EventKind::ComputerRenamed,
        Author::User(owner),
        serde_json::json!({"computer": computer, "name": "Renamed"}),
    );
    push(
        EventKind::ScreenControl,
        Author::User(owner),
        serde_json::json!({
            "session": "session",
            "bot": bot,
            "controller": owner,
            "action": "claimed",
        }),
    );
    push(
        EventKind::RunFinished,
        Author::Bot(bot),
        run_finished(run, "succeeded"),
    );

    for event in events {
        apply_both_cold_ok(&mut direct, &mut overlay, &mut cold, &event);
    }
}

#[test]
fn plugin_update_errors_match_for_state_and_overlay_without_panicking() {
    let owner = Id::new();
    let installed = Id::new();
    let other = Id::new();
    let missing = Id::new();
    let install = |plugin, name: &str| {
        event(
            EventKind::PluginInstalled,
            Author::User(owner),
            serde_json::json!({
                "plugin": plugin,
                "name": name,
                "version": "1.0.0",
                "digest": "a".repeat(64),
                "source": "https://example.com/plugin",
                "servers": [],
                "skills": [],
            }),
            1,
        )
    };
    let mut base = State::default();
    base.apply(&install(installed, "installed")).unwrap();
    base.apply(&install(other, "other")).unwrap();

    for (plugin, name, expected) in [
        (missing, "unique-name", "an updated package must exist"),
        (missing, "other", "an updated package must exist"),
        (
            installed,
            "other",
            "a Space holds one package under each name",
        ),
    ] {
        let event = event(
            EventKind::PluginUpdated,
            Author::User(owner),
            serde_json::json!({
                "plugin": plugin,
                "name": name,
                "version": "2.0.0",
                "digest": "b".repeat(64),
                "source": "https://example.com/plugin",
                "servers": [],
                "skills": [],
            }),
            2,
        );
        let mut direct = base.clone();
        let mut overlay = OverlayState::new(&base);
        let overlay_before = overlay.materialize();
        let direct_result = apply_event::<State, crate::state::ColdStore>(
            &mut direct,
            &mut crate::state::ColdStore::complete(),
            &event,
        );
        let overlay_result = apply_event::<OverlayState<'_>, crate::state::ColdStore>(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            &event,
        );
        assert_eq!(direct_result, Err(expected.to_owned()));
        assert_eq!(overlay_result, Err(expected.to_owned()));
        assert_eq!(direct, base);
        assert_eq!(overlay.materialize(), overlay_before);
        assert_eq!(overlay.base(), &base);
    }
}

#[test]
fn selective_read_set_rejects_unloaded_history_through_the_reducer() {
    let (mut base, owner, bot, chat) = vault_state();
    let page = Id::new();
    base.apply(&acted_event(
        EventKind::PageCreated,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": "Report",
        }),
        4,
    ))
    .unwrap();
    base.apply(&acted_event(
        EventKind::PageSaved,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "page": page,
            "version": 1,
            "media_type": "text/html",
            "size": 5,
            "sha256": "a".repeat(64),
        }),
        5,
    ))
    .unwrap();
    let event = event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({
            "message": Id::new(),
            "chat": chat,
            "text": "",
            "card": {"kind": "page", "input": {"page": page, "version": 1}},
        }),
        6,
    );

    let mut direct = base.clone();
    direct.apply(&event).unwrap();
    let mut unloaded = OverlayState::new(base.hot());
    let mut unloaded_cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::default());
    let error = apply_event(&mut unloaded, &mut unloaded_cold, &event).unwrap_err();
    assert!(error.contains("reducer read set omitted Pages"), "{error}");
    assert_eq!(&unloaded.materialize(), base.hot());

    let mut loaded = OverlayState::new(base.hot());
    let mut loaded_cold =
        ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::default().with_page(page));
    apply_event(&mut loaded, &mut loaded_cold, &event).unwrap();
    assert_eq!(direct.hot(), &loaded.materialize());
}

#[test]
fn a_rejected_event_preserves_earlier_overlay_deltas() {
    let (base, owner, _bot, _chat) = vault_state();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::NotificationMuted,
            Author::User(owner),
            serde_json::json!({
                "user": owner,
                "scope": {"kind": "space"},
                "muted": true,
            }),
            4,
        ),
    );
    let prior = overlay.materialize();
    let rejected = acted_event(
        EventKind::RunFinished,
        Author::Bot(Id::new()),
        owner,
        serde_json::json!({"run": Id::new(), "status": "succeeded"}),
        5,
    );
    let direct_result = apply_event::<State, crate::state::ColdStore>(
        &mut direct,
        &mut crate::state::ColdStore::complete(),
        &rejected,
    );
    let overlay_result = apply_event::<OverlayState<'_>, crate::state::ColdStore>(
        &mut overlay,
        &mut crate::state::ColdStore::complete(),
        &rejected,
    );
    assert_eq!(direct_result, overlay_result);
    assert!(overlay_result.is_err());
    assert_eq!(overlay.materialize(), prior);
    assert_eq!(overlay.base(), base.hot());
}

#[test]
fn deleted_users_and_computers_can_rejoin_with_the_same_id() {
    let (mut base, owner, _bot, _chat) = vault_state();
    let member = Id::new();
    a_user(&mut base, member, 1);
    let computer = Id::new();
    base.apply(&event(
        EventKind::ComputerCreated,
        Author::User(owner),
        serde_json::json!({
            "computer": computer,
            "owner": owner,
            "kind": "hosted",
            "workspace": "/tmp/workspace",
        }),
        2,
    ))
    .unwrap();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    let events = [
        event(
            EventKind::UserRemoved,
            Author::User(member),
            serde_json::json!({"user": member, "owner": owner}),
            3,
        ),
        event(
            EventKind::UserJoined,
            Author::User(member),
            serde_json::json!({"display_name": "Member", "is_admin": false}),
            4,
        ),
        event(
            EventKind::ComputerDeleted,
            Author::User(owner),
            serde_json::json!({"computer": computer}),
            5,
        ),
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            6,
        ),
    ];
    for event in events {
        apply_both_ok(&mut direct, &mut overlay, &event);
    }
    assert_eq!(
        direct.user_order.iter().filter(|id| **id == member).count(),
        1
    );
    assert_eq!(
        direct
            .computer_order
            .iter()
            .filter(|id| **id == computer)
            .count(),
        1
    );
}

#[test]
fn duplicate_ordered_ids_preserve_first_match_and_position_semantics() {
    let owner = Id::new();
    let server = Id::new();
    let add = |name: &str, url: &str| {
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "name": name,
                "url": url,
                "scope": "space",
                "by": owner,
            }),
            1,
        )
    };
    let mut base = State::default();
    base.apply(&add("first", "https://first.example")).unwrap();
    base.apply(&add("second", "https://second.example"))
        .unwrap();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);

    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::McpServerUpdated,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "url": "https://updated.example",
                "credential": false,
                "by": owner,
            }),
            2,
        ),
    );
    assert_eq!(
        direct.mcps[0].url.as_deref(),
        Some("https://updated.example")
    );
    assert_eq!(
        direct.mcps[1].url.as_deref(),
        Some("https://second.example")
    );

    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::McpServerRemoved,
            Author::User(owner),
            serde_json::json!({"server": server}),
            3,
        ),
    );
    assert_eq!(direct.mcps.len(), 1);
    assert_eq!(direct.mcps[0].name, "second");

    apply_both_ok(
        &mut direct,
        &mut overlay,
        &add("third", "https://third.example"),
    );
    assert_eq!(
        direct
            .mcps
            .iter()
            .map(|view| view.name.as_str())
            .collect::<Vec<_>>(),
        ["second", "third"]
    );
    assert_eq!(direct.mcp(server).unwrap().name, "second");
    assert_eq!(overlay.mcp(&server).unwrap().name, "second");

    let plugin = Id::new();
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::PluginInstalled,
            Author::User(owner),
            serde_json::json!({
                "plugin": plugin,
                "name": "cleanup",
                "version": "1.0.0",
                "digest": "a".repeat(64),
                "source": "https://example.com/cleanup",
                "servers": [server],
                "skills": [],
            }),
            5,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::PluginRemoved,
            Author::User(owner),
            serde_json::json!({"plugin": plugin}),
            6,
        ),
    );
    assert!(direct.mcps.is_empty());
    assert!(overlay.materialize().mcps.is_empty());
    assert_eq!(overlay.into_delta().duplicate_ids(), vec![("mcps", server)]);
}

#[test]
fn duplicate_message_id_uses_the_just_pushed_value() {
    let owner = Id::new();
    let mut base = ReplayState::default();
    a_user(&mut base, owner, 0);
    let group = Id::new();
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        1,
    ))
    .unwrap();
    let message = Id::new();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": message, "chat": group, "text": "first"}),
        2,
    ))
    .unwrap();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    apply_event(
        &mut overlay,
        &mut cold,
        &event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": message, "chat": group, "text": "second"}),
            3,
        ),
    )
    .unwrap();
    direct
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": message, "chat": group, "text": "second"}),
            3,
        ))
        .unwrap();
    assert_eq!(
        direct.cold_snapshot().group_threads[&group][&message].preview,
        "second"
    );
    assert_eq!(
        direct.cold_snapshot().messages.len(),
        2,
        "two MessageAdded events keep two cursors for one ID"
    );
    assert_eq!(&overlay.materialize(), direct.hot());
    let cold_snapshot = cold.snapshot();
    let direct_cold = direct.cold_snapshot();
    assert_eq!(cold_snapshot.messages, direct_cold.messages);
    assert_eq!(cold_snapshot.group_threads, direct_cold.group_threads);
}

#[test]
fn nested_group_remove_is_idempotent() {
    let owner = Id::new();
    let mut base = ReplayState::default();
    a_user(&mut base, owner, 0);
    let group = Id::new();
    base.apply(&event(
        EventKind::GroupCreated,
        Author::User(owner),
        serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
        1,
    ))
    .unwrap();
    let root = Id::new();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": root, "chat": group, "text": "root"}),
        2,
    ))
    .unwrap();
    let snapshot = base.cold_snapshot();
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    assert!(cold.remove_group_threads(group));
    assert!(!cold.remove_group_threads(group));
    assert!(!cold.snapshot().group_threads.contains_key(&group));
    assert!(snapshot.group_threads.contains_key(&group));
}

#[test]
fn approval_requested_rejection_order_matches_for_state_and_overlay() {
    let (mut base, owner, bot, chat) = vault_state();
    let run = Id::new();
    start_run(&mut base, bot, owner, chat, run, 4);
    let approval = Id::new();
    let requested = approval_requested(chat, bot, base.bots[&bot].computer, owner, run, approval);
    base.apply(&acted_event(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        owner,
        requested.clone(),
        6,
    ))
    .unwrap();

    for (case, expected) in [
        ("missing-run", "an approval must belong to a started run"),
        ("not-working", "an approval must belong to a working run"),
        (
            "identity",
            "an approval must name its run's Bot, Chat, Computer, and User",
        ),
    ] {
        let mut case_base = base.clone();
        let mut data = requested.clone();
        match case {
            "missing-run" => {
                case_base.runs.remove(&run);
            }
            "not-working" => {
                case_base.runs.get_mut(&run).unwrap().status = RunStatus::Succeeded;
            }
            "identity" => {
                case_base.runs.get_mut(&run).unwrap().status = RunStatus::Running;
                data["bot"] = serde_json::json!(Id::new());
            }
            _ => unreachable!(),
        }
        let event = acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            data,
            7,
        );
        let mut direct = case_base.clone();
        let mut overlay = OverlayState::new(case_base.hot());
        let mut cold = ColdStore::from_snapshot(case_base.cold_snapshot(), ReadSet::all());
        let direct_result = direct.apply(&event);
        let overlay_result = apply_event(&mut overlay, &mut cold, &event);
        assert_eq!(direct_result, Err(expected.to_owned()));
        assert_eq!(overlay_result, Err(expected.to_owned()));
        assert_eq!(direct, case_base);
        assert_eq!(&overlay.materialize(), case_base.hot());
    }
}

#[test]
fn approval_decided_preserves_legacy_partial_mutation_order() {
    let (mut base, owner, bot, chat) = vault_state();
    let run = Id::new();
    start_run(&mut base, bot, owner, chat, run, 4);
    let approval = Id::new();
    let mut requested =
        approval_requested(chat, bot, base.bots[&bot].computer, owner, run, approval);
    requested["reason"] = serde_json::json!("first_use_local");
    // An attended card offers the machine's whole range, so its allow keeps
    // the cross-Run first use this test's legacy order records.
    requested["lasting_scope"] =
        serde_json::json!({"local_computer": {"computer": base.bots[&bot].computer}});
    requested["lasting_scope_display"] =
        serde_json::json!({"local_computer": {"computer": base.bots[&bot].computer}});
    base.apply(&acted_event(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        owner,
        requested,
        6,
    ))
    .unwrap();
    let event = acted_event(
        EventKind::ApprovalDecided,
        Author::User(owner),
        owner,
        approval_decided(run, approval, true, owner),
        7,
    );
    for case in ["missing-run", "not-working", "identity-mismatch"] {
        let mut case_base = base.clone();
        match case {
            "missing-run" => {
                case_base.runs.remove(&run);
            }
            "not-working" => {
                case_base.runs.get_mut(&run).unwrap().status = RunStatus::Succeeded;
            }
            "identity-mismatch" => {
                let view = case_base.runs.get_mut(&run).unwrap();
                view.bot = Id::new();
                view.chat = Id::new();
                view.acting = Id::new();
            }
            _ => unreachable!(),
        }
        let mut direct = case_base.clone();
        let mut overlay = OverlayState::new(case_base.hot());
        let mut cold = ColdStore::from_snapshot(case_base.cold_snapshot(), ReadSet::all());
        let direct_result = direct.apply(&event);
        let overlay_result = apply_event(&mut overlay, &mut cold, &event);
        assert_eq!(direct_result, overlay_result);
        if case == "missing-run" {
            assert_eq!(
                direct.approval(approval).unwrap().decided,
                None,
                "a rejected decision rolls its cold Approval back"
            );
            assert_eq!(
                direct_result,
                Err("a decided approval must belong to a started run".to_owned())
            );
            assert!(direct.first_use_allowed.is_empty());
            assert!(direct.app_control_runs.is_empty());
            assert!(direct.screen_runs.is_empty());
            assert_eq!(&overlay.materialize(), case_base.hot());
        } else {
            assert!(direct_result.is_ok());
            assert_eq!(direct.approval(approval).unwrap().decided, Some(true));
            assert_eq!(direct.runs[&run].status, RunStatus::Running);
            assert!(
                direct
                    .first_use_allowed
                    .contains(&(bot, owner, base.bots[&bot].computer))
            );
            assert_eq!(direct.hot(), &overlay.materialize());
            assert_eq!(cold.snapshot().approvals, direct.cold_snapshot().approvals);
        }
    }
}

#[test]
fn multiple_tasks_for_one_run_keep_btree_selection_order() {
    let (mut base, owner, bot, chat) = vault_state();
    let run = Id::new();
    start_run(&mut base, bot, owner, chat, run, 4);
    let mut ids = [Id::new(), Id::new()];
    ids.sort_unstable();
    let (small, large) = (ids[0], ids[1]);
    let group = Id::new();
    for task in [small, large] {
        base.cold_mut().insert_task(
            task,
            TaskView {
                task,
                group,
                root_message: Id::new(),
                origin_message: None,
                external_taint: None,
                thread: Id::new(),
                title: None,
                owner,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                state: TaskState::Claimed,
                active_run: Some(run),
                claimed_by: Some(bot),
                created: Timestamp::from_microseconds(0).unwrap(),
                changed_seq: Seq::from_i64(0).unwrap(),
                state_reason: None,
                state_history: None,
                archived_at: None,
                state_changed_at: None,
                work_plan_summary: None,
            },
        );
    }
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(base.hot());
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    apply_both_cold_ok(
        &mut direct,
        &mut overlay,
        &mut cold,
        &event(
            EventKind::TaskUpdated,
            Author::User(owner),
            serde_json::json!({"task": small, "tags": ["updated"]}),
            6,
        ),
    );
    apply_both_cold_ok(
        &mut direct,
        &mut overlay,
        &mut cold,
        &acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            run_finished(run, "failed"),
            7,
        ),
    );
    assert_eq!(
        direct.task(small).unwrap().state,
        TaskState::Claimed,
        "a finished Run leaves the Task to its recorded transition"
    );
    apply_both_cold_ok(
        &mut direct,
        &mut overlay,
        &mut cold,
        &acted_event(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "task": small,
                "state": "failed",
                "run": null,
                "bot": null,
                "by": owner,
            }),
            8,
        ),
    );
    assert_eq!(direct.task(small).unwrap().state, TaskState::Failed);
    assert_eq!(direct.task(large).unwrap().state, TaskState::Claimed);
}

#[test]
fn message_history_write_touches_only_the_changed_key() {
    let (state, owner, _bot, chat) = vault_state();
    let mut base = state;
    let first = Id::new();
    base.apply(&event(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": first, "chat": chat, "text": "first"}),
        4,
    ))
    .unwrap();
    let template = base.message(first, chat).unwrap().clone();
    let snapshot = base.cold_snapshot();
    let mut messages = snapshot.messages.clone();
    for index in 0..1_000_i64 {
        let mut message = template.clone();
        message.id = Id::from_deterministic(11, &[&(index as u64).to_be_bytes()]);
        message.seq = Seq::from_i64(5 + index).unwrap();
        messages.push(message);
    }
    let snapshot = ColdSnapshot {
        messages,
        ..snapshot
    };
    let mut cold = ColdStore::from_snapshot(snapshot.clone(), ReadSet::all());
    cold.begin_event(Seq::from_i64(2000).unwrap());
    let mut changed = cold.message_value(first, chat).unwrap().clone();
    changed.text = "changed".to_owned();
    cold.push_message(changed);
    cold.commit_event();
    let delta = cold.into_delta();
    assert_eq!(delta.messages.changes.len(), 1);
    let mut patched = snapshot.clone();
    delta.apply_to(&mut patched);
    assert_eq!(patched.messages.len(), 1_001);
    assert_eq!(
        patched.messages.get_first(first, chat).unwrap().text,
        "changed"
    );
    assert_eq!(snapshot.messages.len(), 1_001);
    assert_eq!(
        snapshot.messages.get_first(first, chat).unwrap().text,
        "first"
    );
}

#[test]
fn passive_control_wait_and_resume_leave_overlay_tasks_clean() {
    let (mut base, owner, bot, _chat) = vault_state();
    let group = Id::new();
    let root = Id::new();
    let task = Id::new();
    let run = Id::new();
    let command = Id::new();
    for event in [
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Ops"}),
            4,
        ),
        event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
            5,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": root, "chat": group, "text": "task"}),
            6,
        ),
        event(
            EventKind::TaskCreated,
            Author::User(owner),
            serde_json::json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "state": "ready",
                "tags": [],
                "needs": [],
            }),
            7,
        ),
        acted_event(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "task": task,
                "state": "claimed",
                "run": run,
                "bot": bot,
                "by": owner,
            }),
            8,
        ),
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": group,
                "bot": bot,
                "command": command,
                "message": root,
                "origin": "board_task",
            }),
            9,
        ),
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": group,
                "bot": bot,
                "command": command,
                "message": root,
            }),
            10,
        ),
    ] {
        base.apply(&event).unwrap();
    }

    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    let mut cold = ColdStore::from_snapshot(base.cold_snapshot(), ReadSet::all());
    for event in [
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            11,
        ),
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            12,
        ),
    ] {
        apply_event(&mut overlay, &mut cold, &event).unwrap();
        direct.apply(&event).unwrap();
    }
    assert_eq!(direct.task(task).unwrap().state, TaskState::Claimed);
    assert!(
        cold.into_delta().tasks.changes.is_empty(),
        "passive Control wait and resume must not dirty ColdStore.tasks"
    );
}

#[test]
fn an_oauth_client_change_replays_identically_through_the_overlay() {
    let owner = Id::new();
    let server = Id::new();
    let mut base = State::default();
    base.apply(&event(
        EventKind::McpServerAdded,
        Author::User(owner),
        serde_json::json!({
            "server": server,
            "name": "gmail",
            "url": "https://gmail.example.com/mcp",
            "scope": "space",
            "by": owner,
        }),
        1,
    ))
    .unwrap();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    for change in [
        event(
            EventKind::McpOAuthClientSet,
            Author::User(owner),
            serde_json::json!({
                "server": server,
                "client_id": "client-1",
                "has_secret": false,
                "auth_method": "none",
                "by": owner,
                "scope": "space",
            }),
            2,
        ),
        event(
            EventKind::McpOAuthClientCleared,
            Author::User(owner),
            serde_json::json!({"server": server, "by": owner, "scope": "space"}),
            3,
        ),
        event(
            EventKind::McpServerAuthRequired,
            Author::User(owner),
            serde_json::json!({"server": server, "auth_required": true, "scope": "space"}),
            4,
        ),
    ] {
        apply_both_ok(&mut direct, &mut overlay, &change);
    }
    assert_eq!(&overlay.materialize(), &direct);
    assert_eq!(direct.mcp(server).unwrap().oauth_client, None);
    assert!(direct.mcp(server).unwrap().auth_required);
}

#[test]
fn a_local_execution_policy_projects_the_same_way_in_state_and_overlay() {
    let (base, owner, _bot, _chat) = vault_state();
    let computer = Id::new();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
                "name": "Laptop",
            }),
            4,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::LocalExecutionPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": computer, "policy": "ask_every"}),
            5,
        ),
    );
    assert_eq!(
        direct.computers.get(&computer).unwrap().execution_policy,
        Some(neha::record::LocalExecutionPolicy::AskEvery)
    );
    assert_eq!(&overlay.materialize(), direct.hot());
}

#[test]
fn a_computer_grant_projects_the_same_way_in_state_and_overlay() {
    let (base, owner, bot, _chat) = vault_state();
    let computer = Id::new();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/granted",
                "name": "Laptop",
            }),
            4,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerGrantAdded,
            Author::User(owner),
            serde_json::json!({"computer": computer, "bot": bot}),
            5,
        ),
    );
    assert!(direct.has_computer_grant(computer, bot));
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerGrantRemoved,
            Author::User(owner),
            serde_json::json!({"computer": computer, "bot": bot}),
            6,
        ),
    );
    assert!(!direct.has_computer_grant(computer, bot));
}

#[test]
fn application_grants_and_foreground_policy_project_the_same_way_in_state_and_overlay() {
    let (base, owner, _bot, _chat) = vault_state();
    let computer = Id::new();
    let mut direct = base.clone();
    let mut overlay = OverlayState::new(&base);
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
                "name": "Laptop",
            }),
            4,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerAppGrantSet,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "app_id": "com.example.notes",
                "app_name": "Notes",
                "allow_foreground": false,
            }),
            5,
        ),
    );
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerAppForegroundPolicySet,
            Author::User(owner),
            serde_json::json!({"computer": computer, "require_foreground_consent": false}),
            6,
        ),
    );
    assert_eq!(direct.computers[&computer].app_grants.len(), 1);
    assert_eq!(
        direct.computers[&computer].require_foreground_consent,
        Some(false)
    );
    assert_eq!(&overlay.materialize(), direct.hot());
    apply_both_ok(
        &mut direct,
        &mut overlay,
        &event(
            EventKind::ComputerAppGrantRevoked,
            Author::User(owner),
            serde_json::json!({"computer": computer, "app_id": "com.example.notes"}),
            7,
        ),
    );
    assert!(direct.computers[&computer].app_grants.is_empty());
    assert_eq!(&overlay.materialize(), direct.hot());
}
