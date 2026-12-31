use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use neha::id::Id;
use neha::record::RunOrigin;
use neha::seq::Seq;
use neha_record::state::RunStatus;

use crate::run::journal::PreparedCompaction;

use super::*;
use crate::run::queue::tests::FakeLinks;
use neha_record::clock::ManualClock;

#[tokio::test]
async fn background_compaction_is_single_flight_per_lane_and_capped_across_lanes() {
    let queue = Arc::new(RunQueue::new());
    let (bot, chat) = (Id::new(), Id::new());
    let first = queue
        .begin_background_compaction(bot, chat, None)
        .expect("a free Space slot");
    assert!(
        queue.begin_background_compaction(bot, chat, None).is_none(),
        "one background task per lane"
    );
    let second_lane = (Id::new(), Id::new());
    let second = queue
        .begin_background_compaction(second_lane.0, second_lane.1, None)
        .expect("a second Space slot");
    assert!(
        queue
            .begin_background_compaction(Id::new(), Id::new(), None)
            .is_none(),
        "two background compactions per Space at most"
    );
    first.succeed();
    let third_lane = (Id::new(), Id::new());
    let third = queue
        .begin_background_compaction(third_lane.0, third_lane.1, None)
        .expect("a settled task frees its permit");
    second.skip();
    third.skip();
    queue.shutdown().await;
}

#[tokio::test]
async fn a_staged_commit_blocks_the_lane_until_flushed() {
    let queue = Arc::new(RunQueue::new());
    let (bot, chat, acting) = (Id::new(), Id::new(), Id::new());
    queue.store_pending_background_compaction(
        bot,
        chat,
        None,
        PreparedCompaction {
            chat,
            thread: None,
            bot,
            acting,
            up_to_seq: Seq::from_i64(9).expect("a cursor"),
            summary: "staged".to_owned(),
        },
    );
    assert!(
        queue.begin_background_compaction(bot, chat, None).is_none(),
        "a staged summary is one lane's single flight"
    );
    queue.shutdown().await;
}

#[tokio::test]
async fn background_compaction_failure_backs_off_only_its_own_lane() {
    let clock = Arc::new(ManualClock::default());
    let queue = Arc::new(RunQueue::with_clock(clock.clone()));
    let (bot, chat) = (Id::new(), Id::new());
    let cut = Seq::from_i64(11).expect("a cursor");
    let guard = queue
        .begin_background_compaction(bot, chat, None)
        .expect("a free Space slot");
    guard.fail(Some(cut));
    assert_eq!(
        queue.last_failed_background_up_to(bot, chat, None),
        Some(cut)
    );
    assert!(
        queue.begin_background_compaction(bot, chat, None).is_none(),
        "the lane waits out its backoff"
    );
    assert!(
        queue
            .begin_background_compaction(bot, Id::new(), None)
            .is_some(),
        "another lane stays eligible"
    );
    clock.advance(Duration::from_secs(59));
    assert!(
        queue.begin_background_compaction(bot, chat, None).is_none(),
        "the first backoff is 60 seconds"
    );
    clock.advance(Duration::from_secs(1));
    assert!(
        queue.begin_background_compaction(bot, chat, None).is_some(),
        "the lane is eligible again once its backoff expires"
    );
    queue.shutdown().await;
}

#[tokio::test]
async fn dropping_an_unsettled_slot_fails_the_lane_instead_of_wedging_it() {
    let queue = Arc::new(RunQueue::new());
    let (bot, chat) = (Id::new(), Id::new());
    let guard = queue
        .begin_background_compaction(bot, chat, None)
        .expect("a free Space slot");
    drop(guard);
    assert_eq!(queue.last_failed_background_up_to(bot, chat, None), None);
    assert!(
        queue.begin_background_compaction(bot, chat, None).is_none(),
        "a dropped slot still releases its permit and backs the lane off"
    );
    queue.shutdown().await;
}

#[tokio::test]
async fn stop_and_shutdown_abort_and_join_background_tasks() {
    let ended = Arc::new(AtomicBool::new(false));
    struct EndGuard(Arc<AtomicBool>);
    impl Drop for EndGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let queue = Arc::new(RunQueue::new());
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let guard = EndGuard(Arc::clone(&ended));
    let handle = tokio::spawn(async move {
        let _guard = guard;
        let _ = started_tx.send(());
        std::future::pending::<()>().await;
    });
    queue.track_background_task(handle);
    started_rx.await.expect("the background task started");
    queue.stop();
    queue.shutdown().await;
    assert!(
        ended.load(Ordering::SeqCst),
        "shutdown aborts and joins the background task"
    );
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn join_pumps_for_test_aborts_background_tasks() {
    let ended = Arc::new(AtomicBool::new(false));
    struct EndGuard(Arc<AtomicBool>);
    impl Drop for EndGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let queue = Arc::new(RunQueue::new());
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let guard = EndGuard(Arc::clone(&ended));
    let handle = tokio::spawn(async move {
        let _guard = guard;
        let _ = started_tx.send(());
        std::future::pending::<()>().await;
    });
    queue.track_background_task(handle);
    started_rx.await.expect("the background task started");
    queue.join_pumps_for_test().await;
    assert!(
        ended.load(Ordering::SeqCst),
        "the fatal-path join aborts and joins background tasks too"
    );
}

#[tokio::test]
async fn expired_background_lane_entries_are_pruned_instead_of_leaking() {
    let clock = Arc::new(ManualClock::default());
    let queue = Arc::new(RunQueue::with_clock(clock.clone()));
    let (bot, old_chat, fresh_chat) = (Id::new(), Id::new(), Id::new());
    let guard = queue
        .begin_background_compaction(bot, old_chat, None)
        .expect("slot");
    guard.fail(Some(Seq::from_i64(10).unwrap()));
    assert_eq!(
        queue.bg_compactions.lanes.lock().expect("lanes lock").len(),
        1
    );

    // Once the backoff plus stale TTL pass, a later compaction prunes the
    // dead lane entry.
    clock.advance(Duration::from_secs(60) + BG_COMPACTION_STALE_TTL);
    let fresh = queue
        .begin_background_compaction(bot, fresh_chat, None)
        .expect("fresh slot");
    assert!(
        !queue
            .bg_compactions
            .lanes
            .lock()
            .expect("lanes lock")
            .contains_key(&(bot, old_chat, None)),
        "expired lane entry was pruned"
    );
    fresh.succeed();
    assert!(
        queue
            .bg_compactions
            .lanes
            .lock()
            .expect("lanes lock")
            .is_empty(),
        "settled idle lane entry was removed"
    );
    queue.shutdown().await;
}
#[test]
fn offline_automation_lane_does_not_hide_a_later_user_lane() {
    let bot = Id::new();
    let acting = Id::new();
    let computer = Id::new();
    let automation_lane: (Id, Option<Id>) = (Id::new(), None);
    let user_lane: (Id, Option<Id>) = (Id::new(), None);
    let mut state = neha_record::state::State::default();
    state.computers.insert(
        computer,
        serde_json::from_value(serde_json::json!({
            "id": computer, "owner": acting, "kind": "local", "online": false,
            "workspace": "workspaces/local", "name": "Laptop",
            "sharing": "exclusive", "space": false,
        }))
        .unwrap(),
    );
    let automation = queued_or_running_run(
        bot,
        automation_lane.0,
        acting,
        10,
        RunStatus::Queued,
        RunOrigin::Automation,
        computer,
    );
    let user = queued_or_running_run(
        bot,
        user_lane.0,
        acting,
        20,
        RunStatus::Queued,
        RunOrigin::User,
        computer,
    );
    state.runs.insert(automation.id, automation);
    state.runs.insert(user.id, user);
    let links = FakeLinks::new();
    let candidates = state
        .runs
        .values()
        .map(|run| (run.id, (run.chat, run.thread_id)));
    let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
    assert!(
        lanes.confirmed.iter().all(|(_, lane)| *lane == user_lane),
        "the offline Automation lane must not consume a wake slot"
    );
    assert_eq!(
        selected_main_wake_lanes(lanes, 1),
        vec![user_lane],
        "the runnable User lane wakes even though it has a later seq"
    );
}

#[test]
fn delayed_process_event_lane_does_not_starve_a_later_user_lane() {
    let bot = Id::new();
    let acting = Id::new();
    let computer = Id::new();
    let process_lane: (Id, Option<Id>) = (Id::new(), None);
    let user_lane: (Id, Option<Id>) = (Id::new(), None);
    let mut state = neha_record::state::State::default();
    let waiting = queued_or_running_run(
        bot,
        process_lane.0,
        acting,
        5,
        RunStatus::Waiting,
        RunOrigin::ProcessEvent,
        computer,
    );
    let deferred = queued_or_running_run(
        bot,
        process_lane.0,
        acting,
        10,
        RunStatus::Queued,
        RunOrigin::ProcessEvent,
        computer,
    );
    let user = queued_or_running_run(
        bot,
        user_lane.0,
        acting,
        20,
        RunStatus::Queued,
        RunOrigin::User,
        computer,
    );
    state.runs.insert(waiting.id, waiting);
    state.runs.insert(deferred.id, deferred);
    state.runs.insert(user.id, user);
    let links = FakeLinks::new();
    let candidates = state
        .runs
        .values()
        .map(|run| (run.id, (run.chat, run.thread_id)));
    let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
    assert_eq!(
        selected_main_wake_lanes(lanes, 1),
        vec![user_lane],
        "a deferred ProcessEvent lane must not starve a runnable User lane"
    );
}

#[test]
fn waiting_runs_do_not_take_a_projection_wake_slot() {
    let bot = Id::new();
    let acting = Id::new();
    let computer = Id::new();
    let waiting_lane: (Id, Option<Id>) = (Id::new(), None);
    let user_lane: (Id, Option<Id>) = (Id::new(), None);
    let mut state = neha_record::state::State::default();
    let waiting = queued_or_running_run(
        bot,
        waiting_lane.0,
        acting,
        10,
        RunStatus::Waiting,
        RunOrigin::User,
        computer,
    );
    let user = queued_or_running_run(
        bot,
        user_lane.0,
        acting,
        20,
        RunStatus::Queued,
        RunOrigin::User,
        computer,
    );
    state.runs.insert(waiting.id, waiting.clone());
    state.runs.insert(user.id, user.clone());
    let links = FakeLinks::new();
    let lanes = collect_main_wake_lanes(
        &state,
        &links,
        bot,
        None,
        [(waiting.id, waiting_lane), (user.id, user_lane)],
        &|_| false,
    );
    assert_eq!(
        selected_main_wake_lanes(lanes, 1),
        vec![user_lane],
        "a Waiting Run must not consume the projection wake slot"
    );
}

#[test]
fn confirmed_queued_lane_wins_the_slot_over_an_earlier_parked_running_lane() {
    let bot = Id::new();
    let acting = Id::new();
    let computer = Id::new();
    let parked_lane: (Id, Option<Id>) = (Id::new(), None);
    let queued_lane: (Id, Option<Id>) = (Id::new(), None);
    let mut state = neha_record::state::State::default();
    let parked = queued_or_running_run(
        bot,
        parked_lane.0,
        acting,
        10,
        RunStatus::Running,
        RunOrigin::User,
        computer,
    );
    let queued = queued_or_running_run(
        bot,
        queued_lane.0,
        acting,
        20,
        RunStatus::Queued,
        RunOrigin::User,
        computer,
    );
    state.runs.insert(parked.id, parked);
    state.runs.insert(queued.id, queued);
    let links = FakeLinks::new();
    let candidates = state
        .runs
        .values()
        .map(|run| (run.id, (run.chat, run.thread_id)));
    let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
    assert_eq!(
        selected_main_wake_lanes(lanes, 1),
        vec![queued_lane],
        "an unconfirmed parked Running lane must not crowd a startable queued lane"
    );
}

#[test]
fn parked_running_lane_with_unready_computer_is_skipped_in_favor_of_ready_parked_lane() {
    let bot = Id::new();
    let acting = Id::new();
    let resetting_computer = Id::new();
    let offline_local = Id::new();
    let online_local = Id::new();
    let resetting_lane: (Id, Option<Id>) = (Id::new(), None);
    let offline_auto_lane: (Id, Option<Id>) = (Id::new(), None);
    let ready_lane: (Id, Option<Id>) = (Id::new(), None);
    let mut state = neha_record::state::State::default();
    for (computer, online) in [
        (resetting_computer, true),
        (offline_local, false),
        (online_local, true),
    ] {
        state.computers.insert(
            computer,
            serde_json::from_value(serde_json::json!({
                "id": computer, "owner": acting, "kind": "local", "online": online,
                "workspace": "workspaces/local", "name": "Laptop",
                "sharing": "exclusive", "space": false,
            }))
            .unwrap(),
        );
    }
    let resetting_run = queued_or_running_run(
        bot,
        resetting_lane.0,
        acting,
        10,
        RunStatus::Running,
        RunOrigin::User,
        resetting_computer,
    );
    let offline_auto = queued_or_running_run(
        bot,
        offline_auto_lane.0,
        acting,
        15,
        RunStatus::Running,
        RunOrigin::Automation,
        offline_local,
    );
    let ready_run = queued_or_running_run(
        bot,
        ready_lane.0,
        acting,
        20,
        RunStatus::Running,
        RunOrigin::User,
        online_local,
    );
    let all_ids = [resetting_run.id, offline_auto.id, ready_run.id];
    state.runs.insert(resetting_run.id, resetting_run);
    state.runs.insert(offline_auto.id, offline_auto);
    state.runs.insert(ready_run.id, ready_run);
    let links = FakeLinks::new();
    links.connect(resetting_computer);
    links.connect(online_local);
    links.set_resetting(resetting_computer, true);
    let candidates = state
        .runs
        .values()
        .map(|run| (run.id, (run.chat, run.thread_id)));
    let lanes = collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false);
    for id in all_ids {
        assert!(
            lanes.parked_runs.contains(&id),
            "parked_runs keeps every parked Running run for activity stamping"
        );
    }
    assert_eq!(
        lanes
            .parked
            .iter()
            .map(|(_, lane)| *lane)
            .collect::<Vec<_>>(),
        vec![ready_lane],
        "resetting and offline-Automation parked lanes are excluded from wake candidates"
    );
    assert_eq!(selected_main_wake_lanes(lanes, 1), vec![ready_lane]);
}

#[test]
fn selected_main_wake_lanes_wakes_trailing_parked_lanes_when_slot_open_while_confirmed_still_wins()
{
    let bot = Id::new();
    let acting = Id::new();
    let computer = Id::new();
    let first_parked: (Id, Option<Id>) = (Id::new(), None);
    let second_parked: (Id, Option<Id>) = (Id::new(), None);
    let confirmed_lane: (Id, Option<Id>) = (Id::new(), None);
    let mut state = neha_record::state::State::default();
    let parked_a = queued_or_running_run(
        bot,
        first_parked.0,
        acting,
        10,
        RunStatus::Running,
        RunOrigin::User,
        computer,
    );
    let parked_b = queued_or_running_run(
        bot,
        second_parked.0,
        acting,
        20,
        RunStatus::Running,
        RunOrigin::User,
        computer,
    );
    let queued = queued_or_running_run(
        bot,
        confirmed_lane.0,
        acting,
        30,
        RunStatus::Queued,
        RunOrigin::User,
        computer,
    );
    state.runs.insert(parked_a.id, parked_a);
    state.runs.insert(parked_b.id, parked_b);
    state.runs.insert(queued.id, queued);
    let links = FakeLinks::new();
    let collect = || {
        let candidates = state
            .runs
            .values()
            .map(|run| (run.id, (run.chat, run.thread_id)));
        collect_main_wake_lanes(&state, &links, bot, None, candidates, &|_| false)
    };
    assert_eq!(
        selected_main_wake_lanes(collect(), 0),
        Vec::<(Id, Option<Id>)>::new(),
        "zero free slots wake no lanes"
    );
    assert_eq!(
        selected_main_wake_lanes(collect(), 1),
        vec![confirmed_lane],
        "confirmed queued lanes still win when they fill all available slots"
    );
    assert_eq!(
        selected_main_wake_lanes(collect(), 2),
        vec![confirmed_lane, first_parked, second_parked],
        "when slots remain after confirmed lanes, every parked lane wakes so an SQL-unready head cannot starve a ready lane behind it"
    );
}

#[test]
fn cascade_main_wake_skips_attempted_parked_lanes_and_never_loops() {
    let bot = Id::new();
    let acting = Id::new();
    let computer = Id::new();
    let first_lane: (Id, Option<Id>) = (Id::new(), None);
    let second_lane: (Id, Option<Id>) = (Id::new(), None);
    let mut state = neha_record::state::State::default();
    let first = queued_or_running_run(
        bot,
        first_lane.0,
        acting,
        10,
        RunStatus::Running,
        RunOrigin::User,
        computer,
    );
    let second = queued_or_running_run(
        bot,
        second_lane.0,
        acting,
        20,
        RunStatus::Running,
        RunOrigin::User,
        computer,
    );
    state.runs.insert(first.id, first);
    state.runs.insert(second.id, second);
    let links = FakeLinks::new();
    let lanes = || {
        collect_main_wake_lanes(
            &state,
            &links,
            bot,
            None,
            state
                .runs
                .values()
                .map(|run| (run.id, (run.chat, run.thread_id))),
            &|_| false,
        )
    };

    assert_eq!(
        selected_main_wake_lanes(lanes(), 1),
        vec![first_lane, second_lane],
        "#1672 wakes every parked lane once a slot is open so an unready head cannot starve a ready lane behind it"
    );
    let mut attempted = std::collections::BTreeSet::new();
    attempted.insert(first_lane);
    assert_eq!(
        cascade_main_wake_lanes(lanes(), 1, &attempted),
        vec![second_lane],
        "a cascade skips the attempted parked lane and wakes the next ready one"
    );

    attempted.insert(second_lane);
    assert!(
        cascade_main_wake_lanes(lanes(), 1, &attempted).is_empty(),
        "once every parked lane was attempted the cascade yields none and cannot loop"
    );
}

#[test]
fn main_wake_slots_skip_full_bots_and_offer_free_slots() {
    assert_eq!(main_wake_slots(3, 3), None, "a full Bot has no wake slot");
    assert_eq!(
        main_wake_slots(3, 4),
        None,
        "an over-limit Bot still has no wake slot"
    );
    assert_eq!(main_wake_slots(3, 2), Some(1));
    assert_eq!(main_wake_slots(0, 0), None);
}

#[tokio::test]
async fn parked_wake_attempts_clear_when_a_bot_retires_or_the_queue_shuts_down() {
    let queue = RunQueue::new();
    let bot = Id::new();
    let lane = (Id::new(), None);
    queue.record_main_wake_attempts(bot, &[lane]);
    assert!(
        queue
            .parked_wake_attempts
            .lock()
            .expect("parked wake attempts lock")
            .get(&bot)
            .is_some_and(|attempted| attempted.contains(&lane))
    );
    queue.retire_bot(bot).await;
    assert!(
        queue
            .parked_wake_attempts
            .lock()
            .expect("parked wake attempts lock")
            .get(&bot)
            .is_none(),
        "retiring a Bot drops its attempted-lane cycle"
    );
    queue.record_main_wake_attempts(bot, &[lane]);
    queue.shutdown().await;
    assert!(
        queue
            .parked_wake_attempts
            .lock()
            .expect("parked wake attempts lock")
            .is_empty(),
        "shutdown drops every attempted-lane cycle"
    );
}

fn queued_or_running_run(
    bot: Id,
    chat: Id,
    acting: Id,
    seq: i64,
    status: RunStatus,
    origin: RunOrigin,
    computer: Id,
) -> neha_record::state::RunView {
    let mut run: neha_record::state::RunView = serde_json::from_value(serde_json::json!({
        "id": Id::new(),
        "chat": chat,
        "bot": bot,
        "acting": acting,
        "command": Id::new(),
        "message": Id::new(),
        "seq": seq.to_string(),
        "status": status,
        "origin": origin,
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
        "subagent": null,
    }))
    .unwrap();
    run.computer = Some(computer);
    run
}

#[test]
fn main_wake_lanes_order_by_earliest_seq_not_uuid() {
    let large_uuid: Id = "01900000-0000-7000-8000-0000000000ff".parse().unwrap();
    let small_uuid: Id = "01900000-0000-7000-8000-000000000001".parse().unwrap();
    assert!(large_uuid > small_uuid);
    let mut later_gap = Id::new();
    while later_gap <= large_uuid {
        later_gap = Id::new();
    }
    let ordered = lanes_by_earliest_seq([
        // The larger UUID lane submitted first, and also has a later run.
        ((large_uuid, None), neha::seq::Seq::from_i64(10).unwrap()),
        ((large_uuid, None), neha::seq::Seq::from_i64(30).unwrap()),
        // The smaller UUID lane submitted later.
        ((small_uuid, None), neha::seq::Seq::from_i64(20).unwrap()),
        (
            (later_gap, Some(large_uuid)),
            neha::seq::Seq::from_i64(25).unwrap(),
        ),
    ]);
    let ordered_lanes: Vec<(Id, Option<Id>)> = ordered.into_iter().map(|(_, lane)| lane).collect();
    assert_eq!(
        ordered_lanes,
        vec![
            (large_uuid, None),
            (small_uuid, None),
            (later_gap, Some(large_uuid))
        ],
        "seq order wins over UUID order, ties and duplicates fold to the earliest run"
    );
}
