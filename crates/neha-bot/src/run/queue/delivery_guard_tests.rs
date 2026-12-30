use std::sync::Arc;

use neha::id::Id;
use neha::record::RunOrigin;
use neha_record::state::{RunStatus, RunView};
use tokio::sync::Notify;

use super::*;

/// A minimal Run row for the delivery guard.
fn view(run: Id, subagent: Option<Id>, status: RunStatus) -> RunView {
    serde_json::from_value(serde_json::json!({
        "id": run,
        "chat": Id::new(),
        "bot": Id::new(),
        "acting": Id::new(),
        "command": run,
        "message": Id::new(),
        "seq": "1",
        "status": status,
        "reply": null,
        "usage": null,
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "cwd_writable": false,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
        "subagent": subagent,
    }))
    .unwrap()
}

#[test]
fn a_working_main_run_suppresses_its_thread_delivery() {
    let bot = Id::new();
    let child = view(Id::new(), Some(Id::new()), RunStatus::Succeeded);
    let mut working = view(Id::new(), None, RunStatus::Running);
    working.bot = bot;
    working.chat = child.chat;
    working.acting = child.acting;
    let mut state = neha_record::state::State::default();
    state.runs.insert(child.id, child.clone());
    state.runs.insert(working.id, working.clone());
    assert!(
        !delivery_needed(&state, bot, &child, &[working.id], &[]),
        "a working main Run consumes the result at its next step"
    );

    // A delivery Run already queued for the same scope suppresses a second
    // one even when no main Run works it.
    let mut queued = view(Id::new(), None, RunStatus::Queued);
    queued.bot = bot;
    queued.chat = child.chat;
    queued.acting = child.acting;
    queued.origin = RunOrigin::SubagentDelivery;
    state.runs.insert(queued.id, queued.clone());
    assert!(
        !delivery_needed(&state, bot, &child, &[queued.id], &[]),
        "one queued delivery Run owns the scope"
    );

    // A queued User Run reads it when it starts: no second lane is needed.
    let mut user = view(Id::new(), None, RunStatus::Queued);
    user.bot = bot;
    user.chat = child.chat;
    user.acting = child.acting;
    state.runs.insert(user.id, user.clone());
    state.runs.remove(&queued.id);
    assert!(!delivery_needed(&state, bot, &child, &[user.id], &[]));
    user.status = RunStatus::Cancelled;
    state.runs.insert(user.id, user.clone());
    assert!(
        delivery_needed(&state, bot, &child, &[user.id], &[]),
        "a cancelled queued Run must not starve the fallback delivery"
    );
}

#[test]
fn active_sibling_batch_check_matches_running_or_queued_and_excludes_waiting() {
    let bot = Id::new();
    let mut finished = view(Id::new(), Some(Id::new()), RunStatus::Succeeded);
    finished.bot = bot;
    let chat = finished.chat;
    let acting = finished.acting;

    let mut state = neha_record::state::State::default();
    state.runs.insert(finished.id, finished.clone());

    // Solo finished subagent never waits.
    assert!(!state_should_wait_for_delivery_batch(
        &state, bot, &finished
    ));

    // A sibling blocked on human Approval/Question (`Waiting`) must not trigger the batch wait.
    let mut waiting_sibling = view(Id::new(), Some(Id::new()), RunStatus::Waiting);
    waiting_sibling.bot = bot;
    waiting_sibling.chat = chat;
    waiting_sibling.acting = acting;
    state.runs.insert(waiting_sibling.id, waiting_sibling);
    assert!(!state_should_wait_for_delivery_batch(
        &state, bot, &finished
    ));

    // A sibling in a different Chat must not trigger the batch wait.
    let mut other_chat_sibling = view(Id::new(), Some(Id::new()), RunStatus::Running);
    other_chat_sibling.bot = bot;
    other_chat_sibling.acting = acting;
    state.runs.insert(other_chat_sibling.id, other_chat_sibling);
    assert!(!state_should_wait_for_delivery_batch(
        &state, bot, &finished
    ));

    // A `Running` sibling in the same `(bot, chat, acting, thread)` triggers the batch window.
    let mut running_sibling = view(Id::new(), Some(Id::new()), RunStatus::Running);
    running_sibling.bot = bot;
    running_sibling.chat = chat;
    running_sibling.acting = acting;
    state
        .runs
        .insert(running_sibling.id, running_sibling.clone());
    assert!(state_should_wait_for_delivery_batch(&state, bot, &finished));

    // If a parent or delivery Run is already active in this scope, no wait is needed.
    let mut active_parent = view(Id::new(), None, RunStatus::Queued);
    active_parent.bot = bot;
    active_parent.chat = chat;
    active_parent.acting = acting;
    state.runs.insert(active_parent.id, active_parent.clone());
    assert!(!state_should_wait_for_delivery_batch(
        &state, bot, &finished
    ));
    state.runs.remove(&active_parent.id);

    // Once that sibling turns `Queued`, it still counts; once `Succeeded`, the wait ends.
    running_sibling.status = RunStatus::Queued;
    state
        .runs
        .insert(running_sibling.id, running_sibling.clone());
    assert!(state_should_wait_for_delivery_batch(&state, bot, &finished));

    running_sibling.status = RunStatus::Succeeded;
    state.runs.insert(running_sibling.id, running_sibling);
    assert!(!state_should_wait_for_delivery_batch(
        &state, bot, &finished
    ));
}

#[test]
fn excluded_runs_do_not_suppress_ordinary_delivery_on_mixed_thread() {
    let bot = Id::new();
    let child = view(Id::new(), Some(Id::new()), RunStatus::Succeeded);
    let mut claim_working = view(Id::new(), None, RunStatus::Running);
    claim_working.bot = bot;
    claim_working.chat = child.chat;
    claim_working.acting = child.acting;
    claim_working.origin = RunOrigin::BoardTask;

    let mut claim_delivery = view(Id::new(), None, RunStatus::Queued);
    claim_delivery.bot = bot;
    claim_delivery.chat = child.chat;
    claim_delivery.acting = child.acting;
    claim_delivery.origin = RunOrigin::SubagentDelivery;

    let mut ordinary_working = view(Id::new(), None, RunStatus::Running);
    ordinary_working.bot = bot;
    ordinary_working.chat = child.chat;
    ordinary_working.acting = child.acting;
    ordinary_working.origin = RunOrigin::User;

    let mut state = neha_record::state::State::default();
    state.runs.insert(child.id, child.clone());
    state.runs.insert(claim_working.id, claim_working.clone());
    state.runs.insert(claim_delivery.id, claim_delivery.clone());
    state
        .runs
        .insert(ordinary_working.id, ordinary_working.clone());

    let excluded = [claim_working.id, claim_delivery.id];
    assert!(
        delivery_needed(
            &state,
            bot,
            &child,
            &[claim_working.id, claim_delivery.id],
            &excluded,
        ),
        "active claim-lane Runs excluded by delivery_decision must not suppress an ordinary child"
    );
    assert!(
        !delivery_needed(
            &state,
            bot,
            &child,
            &[claim_working.id, ordinary_working.id],
            &excluded,
        ),
        "a non-excluded ordinary working Run in the same Thread still suppresses duplicate delivery"
    );
}

#[test]
fn queued_process_event_defers_behind_waiting_process_event_without_blocking_user_runs() {
    let bot = Id::new();
    let chat = Id::new();
    let acting = Id::new();
    let computer = Id::new();

    let mut waiting = view(Id::new(), None, RunStatus::Waiting);
    waiting.bot = bot;
    waiting.chat = chat;
    waiting.acting = acting;
    waiting.computer = Some(computer);
    waiting.origin = RunOrigin::ProcessEvent;
    waiting.seq = neha::seq::Seq::from_i64(1).unwrap();

    let mut queued_wake = view(Id::new(), None, RunStatus::Queued);
    queued_wake.bot = bot;
    queued_wake.chat = chat;
    queued_wake.acting = acting;
    queued_wake.computer = Some(computer);
    queued_wake.origin = RunOrigin::ProcessEvent;
    queued_wake.seq = neha::seq::Seq::from_i64(2).unwrap();

    let mut state = neha_record::state::State::default();
    state.runs.insert(waiting.id, waiting.clone());
    state.runs.insert(queued_wake.id, queued_wake.clone());

    let lane_runs = neha_record::store::read::LaneRuns {
        queued: Some(queued_wake.id),
        active_run: Some(waiting.id),
    };
    let links = super::tests::FakeLinks::new();

    // While a ProcessEvent Run is Waiting in the same lane, a queued
    // ProcessEvent wake stays deferred so two wakes do not race.
    assert!(
        super::next_queued(&state, bot, &links, Lane::Main(chat, None), &lane_runs).is_none(),
        "queued ProcessEvent must wait for Waiting ProcessEvent in the same container"
    );

    // A User Run queued behind it is NOT blocked by the Waiting ProcessEvent.
    let mut user_run = view(Id::new(), None, RunStatus::Queued);
    user_run.bot = bot;
    user_run.chat = chat;
    user_run.acting = acting;
    user_run.computer = Some(computer);
    user_run.origin = RunOrigin::User;
    user_run.seq = neha::seq::Seq::from_i64(3).unwrap();
    state.runs.insert(user_run.id, user_run.clone());

    let chosen = super::next_queued(&state, bot, &links, Lane::Main(chat, None), &lane_runs)
        .expect("User Run must still start ahead of deferred ProcessEvent");
    assert_eq!(chosen.id, user_run.id);

    // Once the waiting ProcessEvent finishes, the deferred wake can start.
    state.runs.get_mut(&waiting.id).unwrap().status = RunStatus::Succeeded;
    let unblocked = super::next_queued(&state, bot, &links, Lane::Main(chat, None), &lane_runs)
        .expect("deferred ProcessEvent starts once waiting ProcessEvent settles");
    assert_eq!(unblocked.id, queued_wake.id);
}

#[test]
fn watch_wake_is_superseded_by_newer_ended_wake_for_same_session() {
    let bot = Id::new();
    let chat = Id::new();
    let acting = Id::new();

    let mut watch = view(Id::new(), None, RunStatus::Queued);
    watch.bot = bot;
    watch.chat = chat;
    watch.acting = acting;
    watch.origin = RunOrigin::ProcessEvent;
    watch.seq = neha::seq::Seq::from_i64(10).unwrap();
    watch.input = Some(
        "[background process bg-1]\nA background process you started has gone quiet.\n".to_owned(),
    );

    let mut ended = view(Id::new(), None, RunStatus::Queued);
    ended.bot = bot;
    ended.chat = chat;
    ended.acting = acting;
    ended.origin = RunOrigin::ProcessEvent;
    ended.seq = neha::seq::Seq::from_i64(11).unwrap();
    ended.input =
        Some("[background process bg-1]\nA background process you started has ended.\n".to_owned());

    let mut other_session = view(Id::new(), None, RunStatus::Queued);
    other_session.bot = bot;
    other_session.chat = chat;
    other_session.acting = acting;
    other_session.origin = RunOrigin::ProcessEvent;
    other_session.seq = neha::seq::Seq::from_i64(12).unwrap();
    other_session.input = Some(
        "[background process bg-2]\nA background process you started has gone quiet.\n".to_owned(),
    );

    let mut state = neha_record::state::State::default();
    state.runs.insert(watch.id, watch.clone());
    state.runs.insert(ended.id, ended.clone());
    state.runs.insert(other_session.id, other_session.clone());

    // Check header parsing and matching invariants directly.
    assert_eq!(
        crate::run::process_wake::wake_session_id(watch.input.as_deref()),
        Some("bg-1")
    );
    assert!(crate::run::process_wake::is_watch_wake_input(
        watch.input.as_deref()
    ));
    assert!(!crate::run::process_wake::is_watch_wake_input(
        ended.input.as_deref()
    ));
    assert!(!super::waiting_process_event_in_container(&state, &watch));
    assert!(super::watch_superseded_in_state(&state, &watch, "bg-1"));
    assert!(!super::watch_superseded_in_state(&state, &ended, "bg-1"));
    assert!(!super::watch_superseded_in_state(
        &state,
        &other_session,
        "bg-2"
    ));
}

#[tokio::test]
async fn active_run_for_thread_matches_mid_run_backfilled_automation_lane() {
    let queue = RunQueue::new();
    let bot = Id::new();
    let group = Id::new();
    let thread = Id::new();
    let sibling_thread = Id::new();
    let automation_run = Id::new();

    // Simulate a live Group Automation Run that started on `(bot, group, None)`
    // and later backfilled `state.runs[&automation_run].thread_id = Some(thread)`.
    let live_worker = tokio::spawn(std::future::pending::<()>());
    {
        let mut bots = queue.bots.lock().expect("run queue lock");
        bots.insert(
            (bot, group, None),
            Pump {
                wake: Arc::new(Notify::new()),
                worker: Some((1, live_worker)),
                wake_pending: false,
                active_run: Some(automation_run),
            },
        );
    }

    let mut run = view(automation_run, None, RunStatus::Running);
    run.bot = bot;
    run.chat = group;
    run.thread_id = Some(thread);
    run.origin = RunOrigin::Automation;
    let mut state = neha_record::state::State::default();
    state.runs.insert(automation_run, run);

    assert_eq!(
        queue.active_run_for_thread(&state, bot, group, Some(thread)),
        Some(automation_run),
        "mid-run backfilled Automation Run is recognized in its new Thread"
    );
    assert_eq!(
        queue.active_run_for_thread(&state, bot, group, Some(sibling_thread)),
        None,
        "sibling Threads remain unblocked"
    );
    assert_eq!(
        queue.active_run_for_thread(&state, bot, group, None),
        Some(automation_run)
    );

    queue.shutdown().await;
}
