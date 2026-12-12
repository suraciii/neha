use super::*;
use crate::state::schedule::{next_unhandled, next_wakeup_at};
use crate::state::{StandingWorkFireView, State};
use neha::record::{
    StandingDaily, StandingMonthly, StandingSchedule, StandingWeekday, StandingWeekly,
};
use neha::seq::Seq;

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn daily(time: &str) -> StandingTrigger {
    StandingTrigger::Schedule(StandingSchedule {
        daily: Some(StandingDaily {
            time: time.to_owned(),
        }),
        ..StandingSchedule::default()
    })
}

fn work(trigger: StandingTrigger, next_due: Option<Timestamp>) -> StandingWorkView {
    StandingWorkView {
        work: Id::new(),
        bot: Id::new(),
        conversation: Id::new(),
        creator: Id::new(),
        name: "test".to_owned(),
        trigger,
        prompt: "do the work".to_owned(),
        prompt_author: Some(Id::new()),
        time_zone: "UTC".to_owned(),
        paused: false,
        done: false,
        next_due,
        failures: 0,
        seq: Seq::ZERO,
        fingerprint: None,
        trigger_generation: 0,
        last_failed_run: None,
        can_manage: None,
    }
}

fn base_state() -> (crate::state::SharedState, Id, Id, Id) {
    let user = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut state = State::default();
    state.users.insert(
        user,
        crate::state::UserView {
            id: user,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Member,
            authenticator: false,
        },
    );
    state.bots.insert(
        bot,
        crate::state::BotView {
            id: bot,
            owner: user,
            access: neha::record::BotAccess::OwnerOnly,
            manage_bots: false,
            name: "Scout".to_owned(),
            computer: Id::new(),
            chat,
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

            instructions: None,
            computer_access: Default::default(),
            granted_computers: Vec::new(),
        },
    );
    state.chats.insert(
        chat,
        crate::state::ChatView {
            id: chat,
            owner: user,
            bot,
            status: crate::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
        },
    );
    (
        crate::state::SharedState::from_state(state),
        user,
        bot,
        chat,
    )
}

fn run_view(work: Id, bot: Id, chat: Id, user: Id, status: RunStatus) -> crate::state::RunView {
    crate::state::RunView {
        result: None,
        delivered: false,
        subagent: None,
        subagent_title: None,
        subagent_parent: None,
        input: None,
        id: Id::new(),
        chat,
        bot,
        acting: user,
        command: Id::new(),
        settles_command: false,
        allow_silent: false,
        origin: RunOrigin::StandingWork,
        standing_work: Some(work),
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone: None,
        budget_deadline: None,
        message: Id::new(),
        thread_id: None,
        seq: Seq::from_i64(1).unwrap(),
        started: None,
        started_at: None,
        finished_at: None,
        status,
        reply: None,
        usage: None,
        usage_seq: neha::seq::Seq::ZERO,
        error: None,
        approval: None,
        vault_request: None,
        question: None,
        cwd: None,
        cwd_writable: false,
        once_grant: None,
        once_read_grant: None,
        computer: None,
        access: None,
        steps: Vec::new(),
        actions: Vec::new(),
        plan: Vec::new(),
        waiting: None,
    }
}

fn quiet_shell_run(
    work: Id,
    bot: Id,
    chat: Id,
    user: Id,
    at: Timestamp,
    seq: i64,
    stdout: &str,
) -> crate::state::RunView {
    let mut run = run_view(work, bot, chat, user, RunStatus::Succeeded);
    run.quiet = true;
    run.standing_command = Some("check".to_owned());
    run.standing_interval = Some(300);
    run.standing_generation = Some(0);
    run.standing_scheduled_at = Some(at);
    run.seq = Seq::from_i64(seq).unwrap();
    run.actions.push(crate::state::ActionView {
        id: Id::new(),
        step: 1,
        tool: "shell".to_owned(),
        arguments: json!({"command": "check"}),
        server: None,
        skill: None,
        script: None,
        script_sha256: None,
        finished: true,
        status: neha::record::ActionStatus::Succeeded,
        output: stdout.to_owned(),
        shell: Some(Box::new(neha::record::ShellOutput {
            exit_code: Some(0),
            stdout_sha256: crate::blobs::digest(stdout.as_bytes()),
            stdout: stdout.to_owned(),
            stdout_truncated: false,
            stdout_complete: true,
        })),
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        computer: None,
    });
    run
}

fn firing(_work: Id, at: Timestamp, outcome: StandingOutcome, _seq: i64) -> StandingWorkFireView {
    StandingWorkFireView {
        scheduled_at: at,
        fired_at: at,
        outcome,
        run_status: None,
        run_error: None,
    }
}

async fn store() -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    (directory, store)
}

#[test]
fn daily_weekly_and_monthly_due_times_follow_the_local_calendar() {
    assert_eq!(
        next_due(&daily("09:00"), at("2025-01-01T08:00:00Z"), "UTC"),
        Some(at("2025-01-01T09:00:00Z"))
    );
    assert_eq!(
        next_due(&daily("09:00"), at("2025-01-01T09:00:00Z"), "UTC"),
        Some(at("2025-01-02T09:00:00Z"))
    );
    let weekly = StandingTrigger::Schedule(StandingSchedule {
        weekly: Some(StandingWeekly {
            weekdays: vec![StandingWeekday::Mon, StandingWeekday::Wed],
            time: "09:00".to_owned(),
        }),
        ..StandingSchedule::default()
    });
    assert_eq!(
        next_due(&weekly, at("2025-01-07T10:00:00Z"), "UTC"),
        Some(at("2025-01-08T09:00:00Z"))
    );
    let monthly = StandingTrigger::Schedule(StandingSchedule {
        monthly: Some(StandingMonthly {
            day: 31,
            time: "09:00".to_owned(),
        }),
        ..StandingSchedule::default()
    });
    assert_eq!(
        next_due(&monthly, at("2025-01-31T09:00:00Z"), "UTC"),
        Some(at("2025-02-28T09:00:00Z"))
    );
    assert_eq!(
        next_due(&monthly, at("2025-02-28T09:00:00Z"), "UTC"),
        Some(at("2025-03-31T09:00:00Z"))
    );
    assert_eq!(
        next_due(&monthly, at("2024-02-28T09:00:00Z"), "UTC"),
        Some(at("2024-02-29T09:00:00Z"))
    );
}

#[test]
fn a_daily_time_keeps_its_wall_hour_across_dst() {
    let trigger = daily("09:00");
    assert_eq!(
        next_due(&trigger, at("2025-03-08T14:00:00Z"), "America/New_York"),
        Some(at("2025-03-09T13:00:00Z"))
    );
    assert_eq!(
        next_due(&trigger, at("2025-03-09T13:00:00Z"), "America/New_York"),
        Some(at("2025-03-10T13:00:00Z"))
    );
}

#[test]
fn a_daily_time_skips_a_nonexistent_dst_wall_time() {
    let trigger = daily("02:30");
    assert_eq!(
        next_due(&trigger, at("2025-03-09T00:00:00Z"), "America/New_York"),
        Some(at("2025-03-10T06:30:00Z"))
    );
}

#[test]
fn a_fixed_interval_is_exact_and_the_firing_key_is_stable() {
    let trigger = StandingTrigger::Schedule(StandingSchedule {
        every_seconds: Some(300),
        ..StandingSchedule::default()
    });
    let start = at("2025-01-01T00:00:00Z");
    assert_eq!(
        next_due(&trigger, start, "UTC"),
        Some(at("2025-01-01T00:05:00Z"))
    );
    let work = Id::new();
    assert_eq!(fire_command(work, start), fire_command(work, start));
    assert_ne!(
        fire_command(work, start),
        fire_command(work, at("2025-01-01T00:05:00Z"))
    );
    assert_ne!(fire_command(work, start), fire_command(Id::new(), start));
}

#[tokio::test]
async fn a_completed_one_time_update_is_refused_before_it_writes() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let at =
        Timestamp::from_microseconds(expiry.clock().now().as_microseconds() + 300_000_000).unwrap();
    let work = ops
        .create(
            Id::new(),
            "once".to_owned(),
            bot,
            chat,
            user,
            "once".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                at: Some(at),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    ops.fire(work.work, at, false, Id::new(), None, None)
        .await
        .unwrap();
    assert!(!ops.view(work.work).unwrap().done);
    let run = match state.read().unwrap().standing_history(work.work, 20)[0].outcome {
        StandingOutcome::Started { run, .. } => run,
        _ => panic!("the one-time schedule started a run"),
    };
    let finished = EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(bot),
        json!({"run": run, "status": "succeeded"}),
    )
    .acting(user);
    let appended = store
        .append(
            AppendRequest::new(Id::new(), "finish-once".to_owned(), vec![finished])
                .with_at(expiry.clock().now()),
        )
        .await
        .unwrap();
    crate::commands::apply(&state, &appended.events).unwrap();
    assert!(ops.view(work.work).unwrap().done);
    let before = store.last_seq().await.unwrap();
    let refused = ops
        .update(
            user,
            Id::new(),
            "pause-done".to_owned(),
            neha::record::StandingWorkUpdate {
                work: work.work,
                name: None,
                trigger: None,
                prompt: None,
                paused: Some(true),
            },
        )
        .await;
    assert!(refused.is_err());
    assert_eq!(store.last_seq().await.unwrap(), before);
}

#[tokio::test]
async fn a_historical_pause_of_completed_work_still_replays() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let computer = state.read().unwrap().bots[&bot].computer;
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let base = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": false}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({
                "computer": computer,
                "owner": user,
                "kind": "hosted",
                "workspace": "/tmp/workspace"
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
                "chat": chat
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
    ];
    store
        .append(AppendRequest::new(Id::new(), "base".to_owned(), base))
        .await
        .unwrap();
    let at =
        Timestamp::from_microseconds(expiry.clock().now().as_microseconds() + 300_000_000).unwrap();
    let work = ops
        .create(
            Id::new(),
            "once".to_owned(),
            bot,
            chat,
            user,
            "once".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                at: Some(at),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    ops.fire(work.work, at, false, Id::new(), None, None)
        .await
        .unwrap();
    let run = match state.read().unwrap().standing_history(work.work, 20)[0].outcome {
        StandingOutcome::Started { run, .. } => run,
        _ => panic!("the one-time schedule started a run"),
    };
    let finished = EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(bot),
        json!({"run": run, "status": "succeeded"}),
    )
    .acting(user);
    let appended = store
        .append(
            AppendRequest::new(Id::new(), "finish-once".to_owned(), vec![finished])
                .with_at(expiry.clock().now()),
        )
        .await
        .unwrap();
    crate::commands::apply(&state, &appended.events).unwrap();
    let historical = EventDraft::new(
        EventKind::StandingWorkUpdated,
        Author::Bot(bot),
        json!({"work": work.work, "paused": true}),
    )
    .acting(user);
    let appended = store
        .append(
            AppendRequest::new(Id::new(), "historical-pause".to_owned(), vec![historical])
                .with_at(expiry.clock().now()),
        )
        .await
        .unwrap();
    crate::commands::apply(&state, &appended.events).unwrap();
    let mut replayed = State::default();
    store.replay(&mut replayed).await.unwrap();
    let replayed = replayed.standing_work.get(&work.work).unwrap();
    assert!(replayed.done);
    assert!(!replayed.paused);
    assert_eq!(replayed.next_due, None);
}

#[tokio::test]
async fn changing_a_paused_trigger_keeps_next_due_empty() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let work = ops
        .create(
            Id::new(),
            "paused".to_owned(),
            bot,
            chat,
            user,
            "paused".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    ops.update(
        user,
        Id::new(),
        "pause".to_owned(),
        neha::record::StandingWorkUpdate {
            work: work.work,
            name: None,
            trigger: None,
            prompt: None,
            paused: Some(true),
        },
    )
    .await
    .unwrap();
    let id = Id::new();
    let arguments = neha::record::StandingWorkUpdate {
        work: work.work,
        name: None,
        trigger: Some(daily("09:00")),
        prompt: None,
        paused: None,
    };
    let view = ops
        .update(user, id, "trigger".to_owned(), arguments.clone())
        .await
        .unwrap();
    assert!(view.paused);
    assert_eq!(view.next_due, None);
    let before = store.last_seq().await.unwrap();
    let retried = ops
        .update(user, id, "trigger".to_owned(), arguments)
        .await
        .unwrap();
    assert_eq!(retried, view);
    assert_eq!(store.last_seq().await.unwrap(), before);
}

#[tokio::test]
async fn admission_rechecks_pause_global_membership_overlap_and_quota() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let chat_view = state.read().unwrap().chats[&chat].clone();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let work = ops
        .create(
            Id::new(),
            "create".to_owned(),
            bot,
            chat,
            user,
            "admission".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    assert!(matches!(
        ops.admission(&work, true, None, true).await.unwrap(),
        Admission::Ready
    ));
    state
        .write()
        .unwrap()
        .standing_work
        .get_mut(&work.work)
        .unwrap()
        .paused = true;
    assert!(matches!(
        ops.admission(&work, true, None, true).await.unwrap(),
        Admission::Skip(StandingSkipReason::Paused, _)
    ));
    state
        .write()
        .unwrap()
        .standing_work
        .get_mut(&work.work)
        .unwrap()
        .paused = false;
    state.write().unwrap().standing_work_paused = true;
    assert!(matches!(
        ops.admission(&work, true, None, true).await.unwrap(),
        Admission::Skip(StandingSkipReason::Paused, _)
    ));
    state.write().unwrap().standing_work_paused = false;
    state.write().unwrap().chats.remove(&chat);
    assert!(matches!(
        ops.admission(&work, true, None, true).await.unwrap(),
        Admission::PauseAndSkip
    ));
    state.write().unwrap().chats.insert(chat, chat_view);
    let active = run_view(work.work, bot, chat, user, RunStatus::Running);
    state.write().unwrap().runs.insert(active.id, active);
    assert!(matches!(
        ops.admission(&work, true, None, true).await.unwrap(),
        Admission::Skip(StandingSkipReason::Active, _)
    ));
    state.write().unwrap().runs.clear();
    let now = expiry.clock().now();
    let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
    state.write().unwrap().standing_admissions = vec![(Id::new(), admitted); 60];
    assert!(matches!(
        ops.admission(&work, true, None, true).await.unwrap(),
        Admission::Skip(StandingSkipReason::Throttled, _)
    ));
}

/// A Group records its firings for every member: an owner's exact monthly
/// amounts must not reach one through a skipped occurrence.
#[tokio::test]
async fn a_group_automation_never_records_the_computer_owners_amounts() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let computer = state.read().unwrap().bots[&bot].computer;
    state.write().unwrap().computers.insert(
        computer,
        crate::state::ComputerView {
            id: computer,
            owner: user,
            kind: "hosted".to_owned(),
            online: false,
            workspace: "/tmp".to_owned(),
            name: "Hosted".to_owned(),
            sharing: neha::record::ComputerSharing::Exclusive,
            space: false,
            screen: false,
            supports_local_viewing: false,
            supports_local_control: false,
            screen_viewers: None,
            app_control: false,
            permissions: vec![],
            asleep: false,
            starting: false,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            path_style: Default::default(),
            sandboxed: None,
            granted_bots: Vec::new(),
            home_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
        },
    );
    // A zero monthly limit refuses admission and names the owner's amounts to
    // the owner.
    store
        .set_member_quota(&crate::billing::StoredMemberQuota {
            user_id: user,
            mode: neha::surface::MemberQuotaMode::Custom,
            monthly_limit_micro_usd: Some(0),
            updated_at: 0,
            updated_by: user,
        })
        .await
        .unwrap();
    let meter = crate::compute_meter::ComputeMeter::new(
        store.clone(),
        state.clone(),
        None,
        None,
        None,
        neha::usage::ComputePolicy {
            rate_micro_usd_per_hour: 60_000,
            paused: false,
        },
    );
    let projected = ProjectedStore::open(Arc::new(store.clone())).await.unwrap();
    let reservations = Arc::new(crate::billing::QuotaReservations::default());
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: Some(StandingQuota {
            store: &projected,
            delegated_models: None,
            reservations: &reservations,
            compute_meter: Some(&meter),
        }),
    };
    let work = ops
        .create(
            Id::new(),
            "create".to_owned(),
            bot,
            chat,
            user,
            "group quota".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    let detail = |admission: Admission| match admission {
        Admission::Skip(StandingSkipReason::QuotaExceeded, Some(detail)) => detail,
        other => panic!("the exhausted limit must skip the firing: {other:?}"),
    };

    let private = detail(ops.admission(&work, true, None, true).await.unwrap());
    assert!(
        private.contains("$0.00"),
        "a private Chat tells the owner what they spent: {private}"
    );

    // The same firing in a Group must not record the owner's amounts for the
    // Group's other readers.
    state.write().unwrap().groups.insert(
        chat,
        serde_json::from_value(json!({
            "id": chat,
            "owner": user,
            "name": "Team",
            "members": [{"member": {"kind": "user", "id": user}, "role": "manage"}],
        }))
        .unwrap(),
    );
    let group = detail(ops.admission(&work, true, None, true).await.unwrap());
    assert!(
        !group.contains('$'),
        "a Group firing must never carry the owner's amounts: {group}"
    );
}

#[tokio::test]
async fn offline_replacement_reuses_the_occupied_concurrency_slot() {
    for concurrent in [1, 3] {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let computer = state.read().unwrap().bots[&bot].computer;
        state.write().unwrap().computers.insert(
            computer,
            crate::state::ComputerView {
                id: computer,
                owner: user,
                kind: "local".to_owned(),
                online: false,
                workspace: "/tmp".to_owned(),
                name: "Local".to_owned(),
                sharing: neha::record::ComputerSharing::Exclusive,
                space: true,
                screen: false,
                supports_local_viewing: false,
                supports_local_control: false,
                screen_viewers: None,
                app_control: false,
                permissions: vec![],
                asleep: false,
                starting: false,
                awake_since: None,
                draining_reason: None,
                supports_grants: true,
                supports_full_access: true,
                supports_cwd: true,
                path_style: Default::default(),
                sandboxed: None,
                granted_bots: Vec::new(),
                home_bots: Vec::new(),
                ssh: None,
                ssh_status: None,
            },
        );
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig {
            standing_work_concurrent: concurrent,
            ..LimitsConfig::default()
        });
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
            quota: None,
        };
        let work = ops
            .create(
                Id::new(),
                "create".to_owned(),
                bot,
                chat,
                user,
                "offline".to_owned(),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let first = work.next_due.unwrap();
        for index in 0..3 {
            let at = Timestamp::from_microseconds(first.as_microseconds() + index * 300_000_000)
                .unwrap();
            ops.fire(work.work, at, false, Id::new(), None, None)
                .await
                .unwrap();
        }
        let state = state.read().unwrap();
        let active: Vec<_> = state
            .runs
            .values()
            .filter(|run| run.standing_work == Some(work.work))
            .collect();
        assert_eq!(active.len(), 3);
        assert_eq!(
            active
                .iter()
                .filter(|run| run.status == RunStatus::Cancelled)
                .count(),
            2
        );
        let latest = active
            .iter()
            .find(|run| run.status == RunStatus::Queued)
            .unwrap();
        assert_eq!(
            latest.standing_scheduled_at,
            Some(Timestamp::from_microseconds(first.as_microseconds() + 600_000_000).unwrap())
        );
    }
}

#[tokio::test]
async fn the_fifty_item_limit_is_enforced_at_creation() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    for index in 0..50 {
        ops.create(
            Id::new(),
            format!("create:{index}"),
            bot,
            chat,
            user,
            format!("work {index}"),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    }
    let completed = state
        .read()
        .unwrap()
        .standing_work
        .values()
        .next()
        .unwrap()
        .work;
    ops.update(
        user,
        Id::new(),
        "pause".to_owned(),
        neha::record::StandingWorkUpdate {
            work: completed,
            name: None,
            trigger: None,
            prompt: None,
            paused: Some(true),
        },
    )
    .await
    .unwrap();
    let paused_refusal = ops
        .create(
            Id::new(),
            "create:paused".to_owned(),
            bot,
            chat,
            user,
            "paused still counts".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await;
    assert!(paused_refusal.is_err());
    {
        let mut state = state.write().unwrap();
        let work = state.standing_work.get_mut(&completed).unwrap();
        work.paused = false;
        work.done = true;
    }
    let accepted = ops
        .create(
            Id::new(),
            "create:50".to_owned(),
            bot,
            chat,
            user,
            "replaces a completed item".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await;
    assert!(accepted.is_ok());
    let refused = ops
        .create(
            Id::new(),
            "create:51".to_owned(),
            bot,
            chat,
            user,
            "one too many".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await;
    assert!(refused.is_err());
}

#[tokio::test]
async fn concurrency_and_hourly_limits_skip_without_moving_the_due_time() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let target = ops
        .create(
            Id::new(),
            "target".to_owned(),
            bot,
            chat,
            user,
            "target".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    let mut others = Vec::new();
    for index in 0..3 {
        let other = ops
            .create(
                Id::new(),
                format!("other:{index}"),
                bot,
                chat,
                user,
                format!("other {index}"),
                StandingTrigger::Schedule(StandingSchedule {
                    every_seconds: Some(300),
                    ..StandingSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let run = run_view(other.work, bot, chat, user, RunStatus::Running);
        state.write().unwrap().runs.insert(run.id, run);
        others.push(other.work);
    }
    let due = target.next_due.unwrap();
    let result = ops
        .fire(target.work, due, false, Id::new(), None, None)
        .await
        .unwrap();
    assert!(matches!(
        result,
        FireResult::Fired(StandingOutcome::Skipped {
            reason: StandingSkipReason::Throttled,
            ..
        })
    ));
    assert_eq!(ops.view(target.work).unwrap().next_due, Some(due));

    state.write().unwrap().runs.clear();
    state.write().unwrap().standing_firings.clear();
    let now = expiry.clock().now();
    let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
    state.write().unwrap().standing_admissions = vec![(Id::new(), admitted); 60];
    let result = ops
        .fire(target.work, due, false, Id::new(), None, None)
        .await
        .unwrap();
    assert!(matches!(
        result,
        FireResult::Fired(StandingOutcome::Skipped {
            reason: StandingSkipReason::Throttled,
            ..
        })
    ));
    assert_eq!(ops.view(target.work).unwrap().next_due, Some(due));
}

#[tokio::test]
async fn a_watcher_reserves_the_last_hourly_slot_before_it_runs() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let mut work = Vec::new();
    for index in 0..2 {
        work.push(
            ops.create(
                Id::new(),
                format!("watch:{index}"),
                bot,
                chat,
                user,
                format!("watch {index}"),
                StandingTrigger::Watch(neha::record::StandingWatch {
                    command: "true".to_owned(),
                    every_seconds: 300,
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap(),
        );
    }
    let admitted =
        Timestamp::from_microseconds(expiry.clock().now().as_microseconds() - 1_000_000).unwrap();
    state.write().unwrap().standing_admissions = vec![(Id::new(), admitted); 59];
    let first = ops
        .fire(
            work[0].work,
            work[0].next_due.unwrap(),
            false,
            Id::new(),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(first, FireResult::Check(_)));
    let second = ops
        .fire(
            work[1].work,
            work[1].next_due.unwrap(),
            false,
            Id::new(),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        second,
        FireResult::Fired(StandingOutcome::Skipped {
            reason: StandingSkipReason::Throttled,
            ..
        })
    ));
    assert_eq!(
        state
            .read()
            .unwrap()
            .runs
            .values()
            .filter(|run| run.quiet)
            .count(),
        1
    );
}

#[tokio::test]
async fn a_changed_check_uses_the_sixtieth_slot_and_throttling_keeps_its_baseline() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let work = ops
        .create(
            Id::new(),
            "watch".to_owned(),
            bot,
            chat,
            user,
            "watch".to_owned(),
            StandingTrigger::Watch(neha::record::StandingWatch {
                command: "check".to_owned(),
                every_seconds: 300,
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    let due = work.next_due.unwrap();
    let previous_at = Timestamp::from_microseconds(due.as_microseconds() - 300_000_000).unwrap();
    let previous = quiet_shell_run(work.work, bot, chat, user, previous_at, 1, "old");
    let current = quiet_shell_run(work.work, bot, chat, user, due, 2, "new");
    {
        let mut state = state.write().unwrap();
        state.runs.insert(previous.id, previous.clone());
        state.runs.insert(current.id, current.clone());
        state.standing_firings.insert(
            work.work,
            vec![firing(
                work.work,
                previous_at,
                StandingOutcome::Checked { run: previous.id },
                1,
            )],
        );
        let now = expiry.clock().now();
        let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
        let mut admissions = vec![(Id::new(), admitted); 58];
        admissions.push((previous.id, admitted));
        admissions.push((current.id, admitted));
        state.standing_admissions = admissions;
    }
    ops.complete_check(current.id).await.unwrap();
    assert!(state.read().unwrap().standing_history(work.work, 20).iter().any(|firing| {
        matches!(firing.outcome, StandingOutcome::Started { check: Some(check), .. } if check == current.id)
    }));
    let baseline = ops.view(work.work).unwrap().fingerprint;

    let throttled_at = Timestamp::from_microseconds(due.as_microseconds() + 300_000_000).unwrap();
    let throttled = quiet_shell_run(work.work, bot, chat, user, throttled_at, 3, "newer");
    {
        let mut state = state.write().unwrap();
        state.runs.retain(|_, run| run.quiet);
        state.runs.insert(throttled.id, throttled.clone());
        let admitted =
            Timestamp::from_microseconds(expiry.clock().now().as_microseconds() - 1_000_000)
                .unwrap();
        state.standing_admissions.push((throttled.id, admitted));
        state.standing_admissions.push((Id::new(), admitted));
    }
    ops.complete_check(throttled.id).await.unwrap();
    assert!(
        state
            .read()
            .unwrap()
            .standing_history(work.work, 20)
            .iter()
            .any(|firing| {
                matches!(
                    firing.outcome,
                    StandingOutcome::Skipped {
                        reason: StandingSkipReason::Throttled,
                        ..
                    }
                )
            })
    );
    assert_eq!(ops.view(work.work).unwrap().fingerprint, baseline);

    let retry_at = Timestamp::from_microseconds(due.as_microseconds() + 600_000_000).unwrap();
    let retry = quiet_shell_run(work.work, bot, chat, user, retry_at, 4, "newer");
    {
        let mut state = state.write().unwrap();
        state.runs.insert(retry.id, retry.clone());
        state.standing_admissions.pop();
        state.standing_admissions.pop();
        state.standing_admissions.pop();
        let admitted =
            Timestamp::from_microseconds(expiry.clock().now().as_microseconds() - 1_000_000)
                .unwrap();
        state.standing_admissions.push((retry.id, admitted));
    }
    ops.complete_check(retry.id).await.unwrap();
    assert!(state.read().unwrap().standing_history(work.work, 20).iter().any(|firing| {
        matches!(firing.outcome, StandingOutcome::Started { check: Some(check), .. } if check == retry.id)
    }));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectedPreviousMode {
    Complete,
    Legacy,
    MalformedOutcome,
    MalformedActions,
}

async fn insert_projected_previous(
    pool: &sqlx::SqlitePool,
    work: Id,
    previous: &crate::state::RunView,
    mode: ProjectedPreviousMode,
) {
    let actions = serde_json::to_string(
        &previous
            .actions
            .iter()
            .map(crate::entities::ActionDto::from)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    if mode == ProjectedPreviousMode::Legacy {
        sqlx::query(
            "INSERT INTO proj_runs (\
             run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
             standing_work_id, standing_scheduled_at, status, seq, usage_seq, cwd_writable, \
             usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
             usage_reasoning, steps_json, actions_json, plan_json\
             ) VALUES (?, ?, ?, ?, ?, ?, 'standing_work', 1, ?, ?, 'succeeded', ?, 0, 0, \
             0, 0, 0, 0, 0, '[]', ?, '[]')",
        )
        .bind(previous.id.to_string())
        .bind(previous.chat.to_string())
        .bind(previous.bot.to_string())
        .bind(previous.acting.to_string())
        .bind(previous.command.to_string())
        .bind(previous.message.to_string())
        .bind(work.to_string())
        .bind(previous.standing_scheduled_at.unwrap().as_microseconds())
        .bind(previous.seq.as_i64())
        .bind(actions)
        .execute(pool)
        .await
        .unwrap();
    } else {
        sqlx::query(
            "INSERT INTO proj_runs (\
             run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
             standing_work_id, standing_scheduled_at, standing_command, standing_interval, \
             standing_generation, standing_manual, status, seq, usage_seq, cwd_writable, \
             usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
             usage_reasoning, steps_json, actions_json, plan_json\
             ) VALUES (?, ?, ?, ?, ?, ?, 'standing_work', 1, ?, ?, ?, ?, ?, 0, 'succeeded', \
             ?, 0, 0, 0, 0, 0, 0, 0, '[]', ?, '[]')",
        )
        .bind(previous.id.to_string())
        .bind(previous.chat.to_string())
        .bind(previous.bot.to_string())
        .bind(previous.acting.to_string())
        .bind(previous.command.to_string())
        .bind(previous.message.to_string())
        .bind(work.to_string())
        .bind(previous.standing_scheduled_at.unwrap().as_microseconds())
        .bind(previous.standing_command.as_deref())
        .bind(previous.standing_interval.map(|value| value as i64))
        .bind(previous.standing_generation.map(|value| value as i64))
        .bind(previous.seq.as_i64())
        .bind(actions)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO proj_standing_firings \
         (work_id, scheduled_at, fired_at, outcome_json, run_id) VALUES (?, ?, 0, ?, ?)",
    )
    .bind(work.to_string())
    .bind(previous.standing_scheduled_at.unwrap().as_microseconds())
    .bind(serde_json::to_string(&StandingOutcome::Checked { run: previous.id }).unwrap())
    .bind(previous.id.to_string())
    .execute(pool)
    .await
    .unwrap();
    match mode {
        ProjectedPreviousMode::MalformedOutcome => {
            sqlx::query(
                "UPDATE proj_standing_firings SET outcome_json = '{not json' \
                 WHERE work_id = ? AND scheduled_at = ?",
            )
            .bind(work.to_string())
            .bind(previous.standing_scheduled_at.unwrap().as_microseconds())
            .execute(pool)
            .await
            .unwrap();
        }
        ProjectedPreviousMode::MalformedActions => {
            sqlx::query("UPDATE proj_runs SET actions_json = '{not json' WHERE run_id = ?")
                .bind(previous.id.to_string())
                .execute(pool)
                .await
                .unwrap();
        }
        ProjectedPreviousMode::Complete | ProjectedPreviousMode::Legacy => {}
    }
}

#[tokio::test]
async fn complete_check_uses_projected_baseline_and_legacy_or_malformed_rows_fall_back_to_hot() {
    for mode in [
        ProjectedPreviousMode::Complete,
        ProjectedPreviousMode::Legacy,
        ProjectedPreviousMode::MalformedOutcome,
        ProjectedPreviousMode::MalformedActions,
    ] {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = crate::bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(crate::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = StandingControl::new(LimitsConfig::default());
        let ops = StandingOps {
            store: &store,
            state: &state,
            events: &events,
            runs: &runs,
            links: &links,
            expiry: &expiry,
            control: &control,
            server: None,
            quota: None,
        };
        let work = ops
            .create(
                Id::new(),
                "watch".to_owned(),
                bot,
                chat,
                user,
                "watch".to_owned(),
                StandingTrigger::Watch(neha::record::StandingWatch {
                    command: "check".to_owned(),
                    every_seconds: 300,
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let due = work.next_due.unwrap();
        let previous_at =
            Timestamp::from_microseconds(due.as_microseconds() - 300_000_000).unwrap();
        let previous = quiet_shell_run(work.work, bot, chat, user, previous_at, 1, "old");
        let current = quiet_shell_run(work.work, bot, chat, user, due, 2, "new");
        {
            let mut state = state.write().unwrap();
            state.runs.insert(current.id, current.clone());
            if mode != ProjectedPreviousMode::Complete {
                state.runs.insert(previous.id, previous.clone());
                state.standing_firings.insert(
                    work.work,
                    vec![firing(
                        work.work,
                        previous_at,
                        StandingOutcome::Checked { run: previous.id },
                        1,
                    )],
                );
            }
        }
        let pool = sqlx::SqlitePool::connect(&format!(
            "sqlite://{}",
            store.database_file().unwrap().display()
        ))
        .await
        .unwrap();
        insert_projected_previous(&pool, work.work, &previous, mode).await;

        ops.complete_check(current.id).await.unwrap();

        assert!(
            state
                .read()
                .unwrap()
                .standing_history(work.work, 20)
                .iter()
                .any(|firing| matches!(
                    firing.outcome,
                    StandingOutcome::Started { check: Some(check), .. } if check == current.id
                )),
            "mode={mode:?} must compare against the previous shell"
        );
        pool.close().await;
    }
}

#[tokio::test]
async fn complete_check_does_not_let_an_older_complete_row_hide_a_newer_legacy_baseline() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let work = ops
        .create(
            Id::new(),
            "watch".to_owned(),
            bot,
            chat,
            user,
            "watch".to_owned(),
            StandingTrigger::Watch(neha::record::StandingWatch {
                command: "check".to_owned(),
                every_seconds: 300,
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    let due = work.next_due.unwrap();
    let older_at = Timestamp::from_microseconds(due.as_microseconds() - 600_000_000).unwrap();
    let newer_at = Timestamp::from_microseconds(due.as_microseconds() - 300_000_000).unwrap();
    let older = quiet_shell_run(work.work, bot, chat, user, older_at, 1, "older-a");
    let newer = quiet_shell_run(work.work, bot, chat, user, newer_at, 2, "newer-b");
    let current = quiet_shell_run(work.work, bot, chat, user, due, 3, "newer-b");
    {
        let mut state = state.write().unwrap();
        state.runs.insert(newer.id, newer.clone());
        state.runs.insert(current.id, current.clone());
        state.standing_firings.insert(
            work.work,
            vec![firing(
                work.work,
                newer_at,
                StandingOutcome::Checked { run: newer.id },
                2,
            )],
        );
    }
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        store.database_file().unwrap().display()
    ))
    .await
    .unwrap();
    insert_projected_previous(&pool, work.work, &older, ProjectedPreviousMode::Complete).await;
    insert_projected_previous(&pool, work.work, &newer, ProjectedPreviousMode::Legacy).await;

    ops.complete_check(current.id).await.unwrap();

    let history = state.read().unwrap().standing_history(work.work, 20);
    assert!(
        history.iter().any(|firing| matches!(
            firing.outcome,
            StandingOutcome::Checked { run } if run == current.id
        )),
        "Hot must compare against the newer legacy baseline B"
    );
    assert!(
        !history.iter().any(|firing| matches!(
            firing.outcome,
            StandingOutcome::Started { check: Some(check), .. } if check == current.id
        )),
        "the older complete projection A must not hide baseline B"
    );
    pool.close().await;
}

struct FailingBaselineStore;

impl StandingAppend for FailingBaselineStore {
    fn append_for_standing(
        &self,
        _request: AppendRequest,
    ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
        panic!("a baseline read failure must not append a firing")
    }

    fn standing_baseline(
        &self,
        _request: StandingBaselineRequest,
    ) -> BoxFuture<'_, Result<Option<neha_computer::ShellOutput>, StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "injected baseline read failure".to_owned(),
            ))
        })
    }
}

#[tokio::test]
async fn complete_check_propagates_projection_read_errors_without_writing() {
    let (state, user, bot, chat) = base_state();
    let mut work = work(
        StandingTrigger::Watch(neha::record::StandingWatch {
            command: "check".to_owned(),
            every_seconds: 300,
        }),
        None,
    );
    work.bot = bot;
    work.conversation = chat;
    work.creator = user;
    let scheduled_at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let current = quiet_shell_run(work.work, bot, chat, user, scheduled_at, 1, "new");
    state
        .write()
        .unwrap()
        .standing_work
        .insert(work.work, work.clone());
    state
        .write()
        .unwrap()
        .runs
        .insert(current.id, current.clone());
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let store = FailingBaselineStore;
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };

    assert!(ops.complete_check(current.id).await.is_err());
    assert!(
        state
            .read()
            .unwrap()
            .standing_history(work.work, 20)
            .is_empty()
    );
}

#[tokio::test]
async fn five_failed_started_runs_auto_pause_and_explain_once() {
    let (_directory, store) = store().await;
    let (state, user, bot, chat) = base_state();
    let (events, _) = tokio::sync::broadcast::channel(64);
    let runs = crate::bot::run::RunQueue::new();
    let links = crate::computer_link::ComputerLinks::new();
    let expiry = Expiry::with_clock(
        Arc::new(crate::clock::ManualClock::default()),
        Duration::from_secs(30 * 60),
    );
    let control = StandingControl::new(LimitsConfig::default());
    let ops = StandingOps {
        store: &store,
        state: &state,
        events: &events,
        runs: &runs,
        links: &links,
        expiry: &expiry,
        control: &control,
        server: None,
        quota: None,
    };
    let work = ops
        .create(
            Id::new(),
            "create".to_owned(),
            bot,
            chat,
            user,
            "failures".to_owned(),
            StandingTrigger::Schedule(StandingSchedule {
                every_seconds: Some(300),
                ..StandingSchedule::default()
            }),
            "do it".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .unwrap();
    let mut history = Vec::new();
    let mut runs = Vec::new();
    for index in 0..5 {
        let run = run_view(work.work, bot, chat, user, RunStatus::Running);
        state.write().unwrap().runs.insert(run.id, run.clone());
        history.push(firing(
            work.work,
            Timestamp::from_microseconds(index).unwrap(),
            StandingOutcome::Started {
                run: run.id,
                check: None,
            },
            index + 1,
        ));
        runs.push(run);
    }
    state
        .write()
        .unwrap()
        .standing_firings
        .insert(work.work, history);
    for run in runs {
        let event = Event {
            seq: Seq::from_i64(100).unwrap(),
            kind: EventKind::RunFinished,
            version: 1,
            at: Timestamp::UNIX_EPOCH,
            author: Author::Bot(bot),
            acting: Some(user),
            command: None,
            data: json!({"run": run.id, "status": RunStatus::Failed, "error": "failed"}),
        };
        crate::store::Projection::apply(&mut *state.write().unwrap(), &event).unwrap();
    }
    ops.maybe_auto_pause(work.work).await.unwrap();
    assert!(ops.view(work.work).unwrap().paused);
    assert_eq!(ops.view(work.work).unwrap().failures, 5);
    assert_eq!(state.read().unwrap().messages.len(), 1);
    ops.maybe_auto_pause(work.work).await.unwrap();
    assert_eq!(state.read().unwrap().messages.len(), 1);

    ops.update(
        user,
        Id::new(),
        "resume".to_owned(),
        neha::record::StandingWorkUpdate {
            work: work.work,
            name: None,
            trigger: None,
            prompt: None,
            paused: Some(false),
        },
    )
    .await
    .unwrap();
    let mut second_history = state.read().unwrap().standing_history(work.work, 20);
    second_history.reverse();
    let mut second_runs = Vec::new();
    for index in 0..5 {
        let run = run_view(work.work, bot, chat, user, RunStatus::Running);
        state.write().unwrap().runs.insert(run.id, run.clone());
        second_history.push(firing(
            work.work,
            Timestamp::from_microseconds(100 + index).unwrap(),
            StandingOutcome::Started {
                run: run.id,
                check: None,
            },
            200 + index,
        ));
        second_runs.push(run);
    }
    state
        .write()
        .unwrap()
        .standing_firings
        .insert(work.work, second_history);
    for run in second_runs {
        let event = Event {
            seq: Seq::from_i64(300).unwrap(),
            kind: EventKind::RunFinished,
            version: 1,
            at: Timestamp::UNIX_EPOCH,
            author: Author::Bot(bot),
            acting: Some(user),
            command: None,
            data: json!({"run": run.id, "status": RunStatus::Failed, "error": "failed again"}),
        };
        crate::store::Projection::apply(&mut *state.write().unwrap(), &event).unwrap();
    }
    ops.maybe_auto_pause(work.work).await.unwrap();
    assert_eq!(state.read().unwrap().messages.len(), 2);
    let events = store.events_from(Seq::ZERO, 1_000).await.unwrap().events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::StandingWorkAutoPaused)
            .count(),
        2
    );
}

#[test]
fn the_stale_cutoff_includes_exactly_twenty_four_hours() {
    let start = at("2025-01-01T00:00:00Z");
    assert!(!is_stale(at("2025-01-01T23:59:59Z"), start));
    assert!(is_stale(at("2025-01-02T00:00:00Z"), start));
    assert!(is_stale(at("2025-01-02T00:00:01Z"), start));
}

#[test]
fn a_one_time_due_is_not_lost_when_it_has_no_successor() {
    let at = at("2025-01-01T00:00:00Z");
    let trigger = StandingTrigger::Schedule(StandingSchedule {
        at: Some(at),
        ..StandingSchedule::default()
    });
    let view = work(trigger, Some(at));
    let state = State::default();
    assert_eq!(latest_due(&state, &view, at), Some(at));
}

#[test]
fn latest_only_catchup_skips_handled_occurrences_and_throttling_rearms() {
    let trigger = StandingTrigger::Schedule(StandingSchedule {
        every_seconds: Some(300),
        ..StandingSchedule::default()
    });
    let first = at("2025-01-01T00:00:00Z");
    let second = at("2025-01-01T00:05:00Z");
    let third = at("2025-01-01T00:10:00Z");
    let mut view = work(trigger, Some(first));
    let mut state = State::default();
    state.standing_work.insert(view.work, view.clone());
    assert_eq!(latest_due(&state, &view, third), Some(third));

    state.standing_firings.insert(
        view.work,
        vec![
            StandingWorkFireView {
                scheduled_at: first,
                fired_at: first,
                outcome: StandingOutcome::Skipped {
                    reason: StandingSkipReason::Throttled,
                    detail: None,
                },
                run_status: None,
                run_error: None,
            },
            StandingWorkFireView {
                scheduled_at: second,
                fired_at: second,
                outcome: StandingOutcome::Skipped {
                    reason: StandingSkipReason::Throttled,
                    detail: None,
                },
                run_status: None,
                run_error: None,
            },
        ],
    );
    view.next_due = Some(first);
    assert_eq!(latest_due(&state, &view, third), Some(third));
    assert_eq!(next_unhandled(&state, &view), Some(third));
}

#[cfg(feature = "postgres")]
#[test]
fn the_durable_wakeup_includes_a_waiting_requests_expiry() {
    let (state, user, bot, chat) = base_state();
    let mut state = state.into_inner().unwrap();
    let due = at("2025-01-01T00:05:00Z");
    let approval_id = Id::new();
    let mut run = run_view(Id::new(), bot, chat, user, RunStatus::Waiting);
    run.approval = Some(approval_id);
    let run_id = run.id;
    state.runs.insert(run.id, run);
    state.approvals.push(crate::state::ApprovalView {
        approval: approval_id,
        run: run_id,
        bot,
        computer: Id::new(),
        transfer_from: None,
        chat,
        thread: None,
        acting: user,
        action: Id::new(),
        index: 0,
        step: 0,
        call: "call".to_owned(),
        tool: "shell".to_owned(),
        arguments: json!({}),
        summary: "run".to_owned(),
        reason: neha::record::ApprovalReason::FirstUseLocal,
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
        cautions: Vec::new(),
        decided: None,
        expires_at: Some(due),
        review_reason: None,
        expired: false,
        handoff: false,
        seq: Seq::from_i64(1).unwrap(),
        subagent_title: None,
    });
    assert_eq!(
        next_wakeup_at(&state, at("2025-01-01T00:00:00Z")),
        Some(due)
    );
}
