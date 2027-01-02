//! Bot tests kept in the Space layer while they need app fixtures or infrastructure.

/// Automation scheduling, limits, and idempotent firing need a real Record
/// store; the pure scheduling rules stay in `neha-bot`.
mod automation {
    use std::sync::Arc;
    use std::time::Duration;

    use futures_util::future::BoxFuture;
    use neha::id::Id;
    use neha::record::{
        Author, AutomationDaily, AutomationOutcome, AutomationSchedule, AutomationSkipReason,
        AutomationTrigger, Event, EventDraft, EventKind, RunOrigin,
    };
    use neha::seq::Seq;
    use neha::time::Timestamp;
    use serde_json::json;

    use crate::config::LimitsConfig;
    use crate::home::Home;
    use neha_bot::automation::{
        Admission, AutomationAppend, AutomationControl, AutomationOps, FireResult,
    };
    use neha_bot::expiry::Expiry;
    use neha_record::state::{
        AutomationFireView, ColdSnapshot, ColdStore, ReadSet, RunStatus, State,
    };
    use neha_record_sql::store::read::AutomationBaselineRequest;
    use neha_record_sql::store::{AppendRequest, AppendResult, Store, StoreError};

    /// The record seam exactly as the Space's bare SQLite test store exposed
    /// before the Bot domain moved out: appends are not applied to Hot state by
    /// the store, so Standing Operations apply them to the fixture's state.
    struct TestStandingStore(Store);

    impl std::ops::Deref for TestStandingStore {
        type Target = Store;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl AutomationAppend for TestStandingStore {
        fn append_for_automation(
            &self,
            request: AppendRequest,
        ) -> BoxFuture<'_, Result<(AppendResult, bool), StoreError>> {
            Box::pin(async move { Ok((self.0.append(request).await?, false)) })
        }

        fn automation_baseline(
            &self,
            request: AutomationBaselineRequest,
        ) -> BoxFuture<'_, Result<Option<neha::computer::ShellOutput>, StoreError>> {
            Box::pin(async move { self.0.reader().automation_baseline(request).await })
        }
    }

    async fn store() -> (tempfile::TempDir, TestStandingStore) {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let store = Store::open(&home).await.unwrap();
        (directory, TestStandingStore(store))
    }

    async fn fired_outcomes(store: &TestStandingStore) -> Vec<AutomationOutcome> {
        let page = store.reader().events_from(Seq::ZERO, 10_000).await.unwrap();
        page.events
            .into_iter()
            .filter(|event| event.kind == EventKind::AutomationFired)
            .filter_map(|event| event.data.get("outcome").cloned())
            .map(|outcome| serde_json::from_value::<AutomationOutcome>(outcome).unwrap())
            .collect()
    }

    fn daily(time: &str) -> AutomationTrigger {
        AutomationTrigger::Schedule(AutomationSchedule {
            daily: Some(AutomationDaily {
                time: time.to_owned(),
            }),
            ..AutomationSchedule::default()
        })
    }

    fn base_state() -> (neha_record::state::SharedState, Id, Id, Id) {
        let user = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let mut state = State::default();
        state.users.insert(
            user,
            neha_record::state::UserView {
                id: user,
                display_name: "Ada".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
        state.bots.insert(
            bot,
            neha_record::state::BotView {
                working_dir: None,
                description: None,
                id: bot,
                owner: user,
                owner_memory_count: None,
                uses_personal_model: None,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer: Id::new(),
                chat,
                starter_prompts: Vec::new(),
                created: Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                mcp_bot_credentials: Vec::new(),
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
            neha_record::state::ChatView {
                id: chat,
                owner: user,
                bot,
                status: neha_record::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            },
        );
        (
            neha_record::state::SharedState::from_state(state),
            user,
            bot,
            chat,
        )
    }

    fn run_view(
        work: Id,
        bot: Id,
        chat: Id,
        user: Id,
        status: RunStatus,
    ) -> neha_record::state::RunView {
        neha_record::state::RunView {
            queued_at: None,
            cwd_configured: false,
            result: None,
            delivered: false,
            tainted: None,
            external_taint: None,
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
            origin: RunOrigin::Automation,
            origin_attended: false,
            origin_automation: None,
            automation: Some(work),
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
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
            error_code: None,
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
            locale: None,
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
    ) -> neha_record::state::RunView {
        let mut run = run_view(work, bot, chat, user, RunStatus::Succeeded);
        run.quiet = true;
        run.automation_command = Some("check".to_owned());
        run.automation_interval = Some(300);
        run.automation_generation = Some(0);
        run.automation_scheduled_at = Some(at);
        run.seq = Seq::from_i64(seq).unwrap();
        run.actions.push(neha_record::state::ActionView {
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
                stdout_sha256: neha::blob::digest(stdout.as_bytes()),
                stdout: stdout.to_owned(),
                stdout_truncated: false,
                stdout_complete: true,
            })),
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            computer: None,
            refused_reason: None,
            refused_computer: None,
        });
        run
    }

    fn firing(
        _work: Id,
        at: Timestamp,
        outcome: AutomationOutcome,
        _seq: i64,
    ) -> AutomationFireView {
        AutomationFireView {
            scheduled_at: at,
            fired_at: at,
            outcome,
            run_status: None,
            run_error: None,
        }
    }

    fn seed_standing_admissions(state: &mut State, admitted: Timestamp, count: usize) -> Id {
        let synthetic_work = Id::new();
        let (bot, chat, owner) = state
            .bots
            .iter()
            .next()
            .map(|(id, view)| (*id, view.chat, view.owner))
            .unwrap_or((Id::new(), Id::new(), Id::new()));
        for index in 0..count {
            let scheduled = Timestamp::from_microseconds(
                admitted.as_microseconds() - i64::try_from(index).unwrap(),
            )
            .unwrap();
            let run = quiet_shell_run(
                synthetic_work,
                bot,
                chat,
                owner,
                scheduled,
                1000 + i64::try_from(index).unwrap(),
                "admitted",
            );
            state.runs.insert(run.id, run);
        }
        synthetic_work
    }

    #[tokio::test]
    async fn a_completed_one_time_update_is_refused_before_it_writes() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
        let at = Timestamp::from_microseconds(expiry.clock().now().as_microseconds() + 300_000_000)
            .unwrap();
        let work = ops
            .create(
                Id::new(),
                "once".to_owned(),
                bot,
                chat,
                user,
                "once".to_owned(),
                AutomationTrigger::Schedule(AutomationSchedule {
                    at: Some(at),
                    ..AutomationSchedule::default()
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
        let outcomes = fired_outcomes(&store).await;
        let run = match &outcomes[0] {
            AutomationOutcome::Started { run, .. } => *run,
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
        let mut cold_base = ColdSnapshot::default();
        cold_base.automation_firings.insert(
            work.work,
            vec![firing(
                work.work,
                at,
                AutomationOutcome::Started { run, check: None },
                1,
            )],
        );
        let mut cold = ColdStore::from_snapshot(cold_base, ReadSet::all());
        {
            let mut hot = state.write().unwrap();
            for event in &appended.events {
                neha_record::state::apply_event(&mut *hot, &mut cold, event).unwrap();
            }
        }
        assert!(ops.view(work.work).unwrap().done);
        let before = store.last_seq().await.unwrap();
        let refused = ops
            .update(
                user,
                Id::new(),
                "pause-done".to_owned(),
                neha::record::AutomationUpdate {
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
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
        let at = Timestamp::from_microseconds(expiry.clock().now().as_microseconds() + 300_000_000)
            .unwrap();
        let work = ops
            .create(
                Id::new(),
                "once".to_owned(),
                bot,
                chat,
                user,
                "once".to_owned(),
                AutomationTrigger::Schedule(AutomationSchedule {
                    at: Some(at),
                    ..AutomationSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        ops.fire(work.work, at, false, Id::new(), None, None)
            .await
            .unwrap();
        let outcomes = fired_outcomes(&store).await;
        let run = match &outcomes[0] {
            AutomationOutcome::Started { run, .. } => *run,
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
        neha_bot::error::BotError::apply(&state, &appended.events).unwrap();
        let historical = EventDraft::new(
            EventKind::AutomationUpdated,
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
        neha_bot::error::BotError::apply(&state, &appended.events).unwrap();
        let mut replayed = neha_record::state::ReplayState::default();
        store.replay(&mut replayed).await.unwrap();
        let replayed = replayed.automation.get(&work.work).unwrap();
        assert!(replayed.done);
        assert!(!replayed.paused);
        assert_eq!(replayed.next_due, None);
    }

    #[tokio::test]
    async fn changing_a_paused_trigger_keeps_next_due_empty() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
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
            neha::record::AutomationUpdate {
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
        let arguments = neha::record::AutomationUpdate {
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
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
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
            .automation
            .get_mut(&work.work)
            .unwrap()
            .paused = true;
        assert!(matches!(
            ops.admission(&work, true, None, true).await.unwrap(),
            Admission::Skip(AutomationSkipReason::Paused, _)
        ));
        state
            .write()
            .unwrap()
            .automation
            .get_mut(&work.work)
            .unwrap()
            .paused = false;
        state.write().unwrap().automations_paused = true;
        assert!(matches!(
            ops.admission(&work, true, None, true).await.unwrap(),
            Admission::Skip(AutomationSkipReason::Paused, _)
        ));
        state.write().unwrap().automations_paused = false;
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
            Admission::Skip(AutomationSkipReason::Active, _)
        ));
        state.write().unwrap().runs.clear();
        let now = expiry.clock().now();
        let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
        seed_standing_admissions(&mut state.write().unwrap(), admitted, 60);
        assert!(matches!(
            ops.admission(&work, true, None, true).await.unwrap(),
            Admission::Skip(AutomationSkipReason::Throttled, _)
        ));
    }

    #[tokio::test]
    async fn offline_replacement_reuses_the_occupied_concurrency_slot() {
        for concurrent in [1, 3] {
            let (_directory, store) = store().await;
            let (state, user, bot, chat) = base_state();
            let computer = state.read().unwrap().bots[&bot].computer;
            state.write().unwrap().computers.insert(
                computer,
                neha_record::state::ComputerView {
                    id: computer,
                    owner: user,
                    kind: "local".to_owned(),
                    online: false,
                    working_dir: "/tmp".to_owned(),
                    name: "Local".to_owned(),
                    sharing: neha::record::ComputerSharing::Exclusive,
                    space: true,
                    screen_geometry: None,
                    paired: None,
                    screen: false,
                    supports_local_viewing: false,
                    supports_local_control: false,
                    screen_viewers: None,
                    app_control: false,
                    permissions: vec![],
                    mcp_servers: None,
                    mcp_error: None,
                    asleep: false,
                    starting: false,
                    queued: None,
                    start_failed: None,
                    restoring: None,
                    awake_since: None,
                    draining_reason: None,
                    supports_grants: true,
                    supports_full_access: true,
                    supports_cwd: true,
                    execution_policy: None,
                    app_grants: Vec::new(),
                    require_foreground_consent: None,
                    update_policy: None,
                    path_style: Default::default(),
                    sandboxed: None,
                    granted_bots: Vec::new(),
                    home_bots: Vec::new(),
                    ssh: None,
                    ssh_status: None,
                    update_status: None,
                    update_target_version: None,
                    update_target_build_id: None,
                    update_capability: None,
                    missing_capabilities: None,
                    update_progress: None,
                    max_background_processes: None,
                    max_background_processes_pinned: None,
                    desktop_auto_install: None,
                    desktop_power: None,
                },
            );
            let (events, _) = tokio::sync::broadcast::channel(64);
            let runs = neha_bot::run::RunQueue::new();
            let links = crate::computer_link::ComputerLinks::new();
            let expiry = Expiry::with_clock(
                Arc::new(neha_record::clock::ManualClock::default()),
                Duration::from_secs(30 * 60),
            );
            let control = AutomationControl::new(LimitsConfig {
                automations_concurrent: concurrent,
                ..LimitsConfig::default()
            });
            let initial_state = state.read().unwrap().clone();
            let ops = AutomationOps {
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
                    AutomationTrigger::Schedule(AutomationSchedule {
                        every_seconds: Some(300),
                        ..AutomationSchedule::default()
                    }),
                    "do it".to_owned(),
                    "UTC".to_owned(),
                )
                .await
                .unwrap();
            let first = work.next_due.unwrap();
            for index in 0..3 {
                let at =
                    Timestamp::from_microseconds(first.as_microseconds() + index * 300_000_000)
                        .unwrap();
                ops.fire(work.work, at, false, Id::new(), None, None)
                    .await
                    .unwrap();
            }
            let appended = store
                .reader()
                .events_from(Seq::ZERO, 10_000)
                .await
                .unwrap()
                .events;
            let mut replayed = neha_record::state::ReplayState::from_snapshot(
                initial_state,
                ColdSnapshot::default(),
            );
            for event in &appended {
                replayed.apply(event).unwrap();
            }
            let active: Vec<_> = replayed
                .all_runs()
                .filter(|run| run.automation == Some(work.work))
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
                latest.automation_scheduled_at,
                Some(Timestamp::from_microseconds(first.as_microseconds() + 600_000_000).unwrap())
            );
        }
    }

    #[tokio::test]
    async fn the_fifty_item_limit_is_enforced_at_creation() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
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
            .automation
            .values()
            .next()
            .unwrap()
            .work;
        ops.update(
            user,
            Id::new(),
            "pause".to_owned(),
            neha::record::AutomationUpdate {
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await;
        assert!(paused_refusal.is_err());
        {
            let mut state = state.write().unwrap();
            let work = state.automation.get_mut(&completed).unwrap();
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
                }),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await;
        assert!(refused.is_err());
    }

    #[tokio::test]
    async fn creating_while_the_space_is_paused_reports_space_paused() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
        let every_five_minutes = || {
            AutomationTrigger::Schedule(AutomationSchedule {
                every_seconds: Some(300),
                ..AutomationSchedule::default()
            })
        };

        let command = Id::new();
        let open = ops
            .create(
                command,
                "create:open".to_owned(),
                bot,
                chat,
                user,
                "open".to_owned(),
                every_five_minutes(),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let result = store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result["user"], json!(user));
        assert_eq!(result["work"], json!(open.work));
        assert!(result["next_due"].is_string());
        assert!(
            result.get("space_paused").is_none(),
            "an unpaused Space keeps the existing result shape: {result}"
        );

        state.write().unwrap().automations_paused = true;
        let command = Id::new();
        let paused = ops
            .create(
                command,
                "create:paused".to_owned(),
                bot,
                chat,
                user,
                "paused".to_owned(),
                every_five_minutes(),
                "do it".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .unwrap();
        let result = store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result["user"], json!(user));
        assert_eq!(result["work"], json!(paused.work));
        assert!(result["next_due"].is_string());
        assert_eq!(result["space_paused"], json!(true));
        assert_eq!(
            result["message"],
            json!(
                "Saved; all Automations are paused, so it will run automatically after resuming."
            )
        );
    }

    #[tokio::test]
    async fn a_saved_automation_confirms_the_local_weekday_of_its_next_run() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
        let command = Id::new();
        let created = ops
            .create(
                command,
                "create:local-weekday".to_owned(),
                bot,
                chat,
                user,
                "lesson reminder".to_owned(),
                AutomationTrigger::Schedule(AutomationSchedule {
                    at: Some("2026-12-21T23:30:00Z".parse::<Timestamp>().unwrap()),
                    ..AutomationSchedule::default()
                }),
                "Prepare the lesson.".to_owned(),
                "Asia/Shanghai".to_owned(),
            )
            .await
            .unwrap();
        let result = store
            .command(command)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result["next_due"], json!("2026-12-21T23:30:00Z"));
        assert_eq!(
            result["message"],
            json!(
                "Saved; it will run automatically on Tuesday, 2026-12-22 at 07:30 (Asia/Shanghai)."
            )
        );
        let updated_command = Id::new();
        ops.update(
            user,
            updated_command,
            "update:local-weekday".to_owned(),
            neha::record::AutomationUpdate {
                work: created.work,
                name: None,
                trigger: Some(AutomationTrigger::Schedule(AutomationSchedule {
                    at: Some("2026-12-23T23:30:00Z".parse::<Timestamp>().unwrap()),
                    ..AutomationSchedule::default()
                })),
                prompt: None,
                paused: None,
            },
        )
        .await
        .unwrap();
        let updated = store
            .command(updated_command)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap();
        assert_eq!(updated["work"]["next_due"], json!("2026-12-23T23:30:00Z"));
        assert_eq!(
            updated["message"],
            json!(
                "Updated; it will run automatically on Thursday, 2026-12-24 at 07:30 (Asia/Shanghai)."
            )
        );
        let paused_command = Id::new();
        ops.update(
            user,
            paused_command,
            "pause:local-weekday".to_owned(),
            neha::record::AutomationUpdate {
                work: created.work,
                name: None,
                trigger: None,
                prompt: None,
                paused: Some(true),
            },
        )
        .await
        .unwrap();
        let paused = store
            .command(paused_command)
            .await
            .unwrap()
            .unwrap()
            .result
            .unwrap();
        assert_eq!(paused["message"], json!("Updated; it is paused."));
    }

    #[tokio::test]
    async fn concurrency_and_hourly_limits_skip_without_moving_the_due_time() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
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
                    AutomationTrigger::Schedule(AutomationSchedule {
                        every_seconds: Some(300),
                        ..AutomationSchedule::default()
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
            FireResult::Fired(AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Throttled,
                ..
            })
        ));
        assert_eq!(ops.view(target.work).unwrap().next_due, Some(due));

        state.write().unwrap().runs.clear();
        let now = expiry.clock().now();
        let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
        seed_standing_admissions(&mut state.write().unwrap(), admitted, 60);
        let result = ops
            .fire(target.work, due, false, Id::new(), None, None)
            .await
            .unwrap();
        assert!(matches!(
            result,
            FireResult::Fired(AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Throttled,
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
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                    AutomationTrigger::Watch(neha::record::AutomationWatch {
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
            Timestamp::from_microseconds(expiry.clock().now().as_microseconds() - 1_000_000)
                .unwrap();
        seed_standing_admissions(&mut state.write().unwrap(), admitted, 59);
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
            FireResult::Fired(AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Throttled,
                ..
            })
        ));
        assert_eq!(
            state
                .read()
                .unwrap()
                .runs
                .values()
                .filter(|run| run.quiet && run.automation == Some(work[0].work))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn a_changed_check_uses_the_sixtieth_slot_and_throttling_keeps_its_baseline() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                AutomationTrigger::Watch(neha::record::AutomationWatch {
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
        let synthetic_work = {
            let mut state = state.write().unwrap();
            let now = expiry.clock().now();
            let admitted = Timestamp::from_microseconds(now.as_microseconds() - 1_000_000).unwrap();
            state.runs.insert(previous.id, previous.clone());
            state.runs.insert(current.id, current.clone());
            seed_standing_admissions(&mut state, admitted, 58)
        };
        ops.complete_check(current.id).await.unwrap();
        let outcomes = fired_outcomes(&store).await;
        assert!(outcomes.iter().any(|firing| matches!(
            firing,
            AutomationOutcome::Started { check: Some(check), .. } if *check == current.id
        )));
        let baseline = ops.view(work.work).unwrap().fingerprint;

        let throttled_at =
            Timestamp::from_microseconds(due.as_microseconds() + 300_000_000).unwrap();
        let throttled = quiet_shell_run(work.work, bot, chat, user, throttled_at, 3, "newer");
        {
            let mut state = state.write().unwrap();
            state.runs.retain(|_, run| run.quiet);
            state.runs.insert(throttled.id, throttled.clone());
        }
        ops.complete_check(throttled.id).await.unwrap();
        let outcomes = fired_outcomes(&store).await;
        assert!(outcomes.iter().any(|firing| matches!(
            firing,
            AutomationOutcome::Skipped {
                reason: AutomationSkipReason::Throttled,
                ..
            }
        )));
        assert_eq!(ops.view(work.work).unwrap().fingerprint, baseline);

        let retry_at = Timestamp::from_microseconds(due.as_microseconds() + 600_000_000).unwrap();
        let retry = quiet_shell_run(work.work, bot, chat, user, retry_at, 4, "newer");
        {
            let mut state = state.write().unwrap();
            state.runs.insert(retry.id, retry.clone());
            state.runs.remove(&throttled.id);
            let synthetic_runs = state
                .runs
                .values()
                .filter(|run| run.automation == Some(synthetic_work))
                .map(|run| run.id)
                .take(2)
                .collect::<Vec<_>>();
            for id in synthetic_runs {
                state.runs.remove(&id);
            }
        }
        ops.complete_check(retry.id).await.unwrap();
        let outcomes = fired_outcomes(&store).await;
        assert!(outcomes.iter().any(|firing| matches!(
            firing,
            AutomationOutcome::Started { check: Some(check), .. } if *check == retry.id
        )));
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
        previous: &neha_record::state::RunView,
        mode: ProjectedPreviousMode,
    ) {
        if mode == ProjectedPreviousMode::Legacy {
            sqlx::query(
                "INSERT INTO runs (\
             run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
             standing_work_id, standing_scheduled_at, status, seq, usage_seq, cwd_writable, \
             usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
             usage_reasoning, steps_json, plan_json\
             ) VALUES (?, ?, ?, ?, ?, ?, 'automation', 1, ?, ?, 'succeeded', ?, 0, 0, \
             0, 0, 0, 0, 0, '[]', '[]')",
            )
            .bind(previous.id.to_string())
            .bind(previous.chat.to_string())
            .bind(previous.bot.to_string())
            .bind(previous.acting.to_string())
            .bind(previous.command.to_string())
            .bind(previous.message.to_string())
            .bind(work.to_string())
            .bind(previous.automation_scheduled_at.unwrap().as_microseconds())
            .bind(previous.seq.as_i64())
            .execute(pool)
            .await
            .unwrap();
        } else {
            sqlx::query(
                "INSERT INTO runs (\
             run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet, \
             standing_work_id, standing_scheduled_at, standing_command, standing_interval, \
             standing_generation, standing_manual, status, seq, usage_seq, cwd_writable, \
             usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
             usage_reasoning, steps_json, plan_json\
             ) VALUES (?, ?, ?, ?, ?, ?, 'automation', 1, ?, ?, ?, ?, ?, 0, 'succeeded', \
             ?, 0, 0, 0, 0, 0, 0, 0, '[]', '[]')",
            )
            .bind(previous.id.to_string())
            .bind(previous.chat.to_string())
            .bind(previous.bot.to_string())
            .bind(previous.acting.to_string())
            .bind(previous.command.to_string())
            .bind(previous.message.to_string())
            .bind(work.to_string())
            .bind(previous.automation_scheduled_at.unwrap().as_microseconds())
            .bind(previous.automation_command.as_deref())
            .bind(previous.automation_interval.map(|value| value as i64))
            .bind(previous.automation_generation.map(|value| value as i64))
            .bind(previous.seq.as_i64())
            .execute(pool)
            .await
            .unwrap();
        }
        for action in &previous.actions {
            sqlx::query(
                "INSERT INTO run_actions (\
             action_id, run_id, step, seq, tool, arguments_json, finished, status, output, \
             shell_json, truncated, omitted_bytes\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, 'succeeded', ?, ?, 0, 0)",
            )
            .bind(action.id.to_string())
            .bind(previous.id.to_string())
            .bind(i64::from(action.step))
            .bind(previous.seq.as_i64())
            .bind(&action.tool)
            .bind(serde_json::to_string(&action.arguments).unwrap())
            .bind(i64::from(action.finished))
            .bind(&action.output)
            .bind(
                action
                    .shell
                    .as_deref()
                    .map(|shell| serde_json::to_string(shell).unwrap()),
            )
            .execute(pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO standing_firings \
         (work_id, scheduled_at, fired_at, outcome_json, run_id) VALUES (?, ?, 0, ?, ?)",
        )
        .bind(work.to_string())
        .bind(previous.automation_scheduled_at.unwrap().as_microseconds())
        .bind(serde_json::to_string(&AutomationOutcome::Checked { run: previous.id }).unwrap())
        .bind(previous.id.to_string())
        .execute(pool)
        .await
        .unwrap();
        match mode {
            ProjectedPreviousMode::MalformedOutcome => {
                sqlx::query(
                    "UPDATE standing_firings SET outcome_json = '{not json' \
                 WHERE work_id = ? AND scheduled_at = ?",
                )
                .bind(work.to_string())
                .bind(previous.automation_scheduled_at.unwrap().as_microseconds())
                .execute(pool)
                .await
                .unwrap();
            }
            ProjectedPreviousMode::MalformedActions => {
                sqlx::query("UPDATE run_actions SET shell_json = '{not json' WHERE run_id = ?")
                    .bind(previous.id.to_string())
                    .execute(pool)
                    .await
                    .unwrap();
            }
            ProjectedPreviousMode::Complete | ProjectedPreviousMode::Legacy => {}
        }
    }

    #[tokio::test]
    async fn complete_check_uses_projected_baseline_and_legacy_or_malformed_rows_fall_back_to_hot()
    {
        for mode in [
            ProjectedPreviousMode::Complete,
            ProjectedPreviousMode::Legacy,
            ProjectedPreviousMode::MalformedOutcome,
            ProjectedPreviousMode::MalformedActions,
        ] {
            let (_directory, store) = store().await;
            let (state, user, bot, chat) = base_state();
            let (events, _) = tokio::sync::broadcast::channel(64);
            let runs = neha_bot::run::RunQueue::new();
            let links = crate::computer_link::ComputerLinks::new();
            let expiry = Expiry::with_clock(
                Arc::new(neha_record::clock::ManualClock::default()),
                Duration::from_secs(30 * 60),
            );
            let control = AutomationControl::new(LimitsConfig::default());
            let ops = AutomationOps {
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
                    AutomationTrigger::Watch(neha::record::AutomationWatch {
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

            let outcomes = fired_outcomes(&store).await;
            assert!(
                outcomes.iter().any(|firing| matches!(
                    firing,
                    AutomationOutcome::Started { check: Some(check), .. } if *check == current.id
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
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                AutomationTrigger::Watch(neha::record::AutomationWatch {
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

        let history = fired_outcomes(&store).await;
        assert!(
            history.iter().any(|firing| matches!(
                firing,
                AutomationOutcome::Checked { run } if *run == current.id
            )),
            "Hot must compare against the newer legacy baseline B"
        );
        assert!(
            !history.iter().any(|firing| matches!(
                firing,
                AutomationOutcome::Started { check: Some(check), .. } if *check == current.id
            )),
            "the older complete projection A must not hide baseline B"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn five_failed_started_runs_auto_pause_and_explain_once() {
        let (_directory, store) = store().await;
        let (state, user, bot, chat) = base_state();
        let (events, _) = tokio::sync::broadcast::channel(64);
        let runs = neha_bot::run::RunQueue::new();
        let links = crate::computer_link::ComputerLinks::new();
        let expiry = Expiry::with_clock(
            Arc::new(neha_record::clock::ManualClock::default()),
            Duration::from_secs(30 * 60),
        );
        let control = AutomationControl::new(LimitsConfig::default());
        let ops = AutomationOps {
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
                AutomationTrigger::Schedule(AutomationSchedule {
                    every_seconds: Some(300),
                    ..AutomationSchedule::default()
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
                AutomationOutcome::Started {
                    run: run.id,
                    check: None,
                },
                index + 1,
            ));
            runs.push(run);
        }
        let mut cold_base = ColdSnapshot::default();
        cold_base.automation_firings.insert(work.work, history);
        let mut cold = ColdStore::from_snapshot(cold_base, ReadSet::all());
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
            neha_record::state::apply_event(&mut *state.write().unwrap(), &mut cold, &event)
                .unwrap();
        }
        ops.maybe_auto_pause(work.work).await.unwrap();
        assert!(ops.view(work.work).unwrap().paused);
        assert_eq!(ops.view(work.work).unwrap().failures, 5);
        let auto_pause_messages = |store_events: &[neha::record::Event]| {
            store_events
                .iter()
                .filter(|event| event.kind == EventKind::MessageAdded)
                .count()
        };
        let events = store.events_from(Seq::ZERO, 1_000).await.unwrap().events;
        assert_eq!(auto_pause_messages(&events), 1);
        ops.maybe_auto_pause(work.work).await.unwrap();
        let events = store.events_from(Seq::ZERO, 1_000).await.unwrap().events;
        assert_eq!(auto_pause_messages(&events), 1);

        ops.update(
            user,
            Id::new(),
            "resume".to_owned(),
            neha::record::AutomationUpdate {
                work: work.work,
                name: None,
                trigger: None,
                prompt: None,
                paused: Some(false),
            },
        )
        .await
        .unwrap();
        let mut second_history = cold
            .automation_firing_history(&work.work)
            .cloned()
            .unwrap_or_default();
        second_history.reverse();
        let mut second_runs = Vec::new();
        for index in 0..5 {
            let run = run_view(work.work, bot, chat, user, RunStatus::Running);
            state.write().unwrap().runs.insert(run.id, run.clone());
            second_history.push(firing(
                work.work,
                Timestamp::from_microseconds(100 + index).unwrap(),
                AutomationOutcome::Started {
                    run: run.id,
                    check: None,
                },
                200 + index,
            ));
            second_runs.push(run);
        }
        let mut second_base = ColdSnapshot::default();
        second_base
            .automation_firings
            .insert(work.work, second_history);
        let mut cold = ColdStore::from_snapshot(second_base, ReadSet::all());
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
            neha_record::state::apply_event(&mut *state.write().unwrap(), &mut cold, &event)
                .unwrap();
        }
        ops.maybe_auto_pause(work.work).await.unwrap();
        let events = store.events_from(Seq::ZERO, 1_000).await.unwrap().events;
        assert_eq!(auto_pause_messages(&events), 2);
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == EventKind::AutomationAutoPaused)
                .count(),
            2
        );
    }
}

/// Background process events over the real Record and a live Space fixture.
mod process_events {

    use std::sync::Arc;
    use std::time::Duration;

    use neha::computer::WatchReason;
    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind, RunOrigin};

    use neha_computer::HostFrame;
    use serde_json::json;

    use crate::commands::fixtures::TestSpace;
    use neha_bot::ports::PlaneHolder;
    use neha_bot::process_events::{
        Cleanup, EventScope, apply_exit_off_queue, clear_auto_wakes, delete_launch_secrets,
        ended_elsewhere, fail_next_background_exit_write_for_test, finish_reconciled_end,
        flush_early_watch_if_recorded, load_launch_secrets, on_ended, on_sync, owner_key,
        reap_computer, record_watch_request, startup_reconcile, store_launch_secrets, sweep,
        wake_unregistered_exit,
    };
    use neha_bot::process_sessions::LaunchSecrets;
    use neha_bot::run::process_wake;
    use neha_bot::run::process_wake::{
        ENDED_WAKE_TAG, EndStage, MAX_PROCESS_AUTO_WAKES, WakeOutcome, wake_command,
    };
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    /// Returns the current Unix time in milliseconds, the record's column unit.
    fn now_millis() -> i64 {
        neha::time::Timestamp::now().as_microseconds() / 1_000
    }

    /// Opens one disposable Space and returns its plane.
    async fn space() -> (tempfile::TempDir, crate::Running, Arc<PlaneHolder>) {
        let dir = tempfile::tempdir().unwrap();
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let running = crate::space::start::start(home, 0).await.unwrap();
        let plane = running.server.plane.plane_holder();
        (dir, running, plane)
    }

    fn row(
        computer: Id,
        bot: Id,
        chat: Id,
        acting: Id,
        owner: &str,
        session: &str,
        status: BackgroundProcessStatus,
    ) -> BackgroundProcessRow {
        BackgroundProcessRow {
            computer_id: computer,
            session_id: session.to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: acting,
            owner_key: owner.to_owned(),
            label: String::new(),
            command_summary: "sleep 5".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: false,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status,
            exit_code: None,
            created_at: now_millis(),
            updated_at: now_millis(),
            exited_at: (status == BackgroundProcessStatus::Exited).then(now_millis),
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        }
    }

    /// Builds the cleanup handles for one test Space.
    fn cleanup<'a>(plane: &'a Arc<PlaneHolder>) -> Cleanup<'a> {
        Cleanup::from_parts(
            plane.store.backend(),
            plane.secrets.as_ref(),
            plane.links.as_ref(),
            plane.process_sessions(),
        )
    }

    /// One Space with a Chat, Bot, and anchor Message whose background
    /// process asks for an exit wake.
    struct WakeFixture {
        space: TestSpace,
        bot: Id,
        computer: Id,
        owner_key: String,
    }

    impl WakeFixture {
        async fn open(notify_on_exit: bool) -> Self {
            Self::open_with(notify_on_exit, |_| {}).await
        }

        async fn open_coding(notify_on_exit: bool) -> Self {
            Self::open_with(notify_on_exit, |process| {
                process.command_summary =
                    "dsh --profile headless --json \"fix the build\"".to_owned();
                process.agent_tool = Some("dsh".to_owned());
                process.agent_session_id = Some("session-wake".to_owned());
            })
            .await
        }

        async fn open_with(
            notify_on_exit: bool,
            configure: impl FnOnce(&mut BackgroundProcessRow),
        ) -> Self {
            let space = TestSpace::open().await;
            let owner = Id::new();
            let bot = Id::new();
            let computer = Id::new();
            let chat = Id::new();
            let message = Id::new();
            space
                .record(
                    Id::new(),
                    "process-wake",
                    vec![
                        EventDraft::new(
                            EventKind::UserJoined,
                            Author::User(owner),
                            json!({"display_name": "Ada", "is_admin": false}),
                        ),
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "local",
                                "workspace": "/tmp/workspace",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Scout",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({"chat": chat, "owner": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({"message": message, "chat": chat, "text": "run it"}),
                        ),
                    ],
                    json!({}),
                )
                .await;
            let owner_key = owner_key(chat, None, owner);
            let mut process = row(
                computer,
                bot,
                chat,
                owner,
                &owner_key,
                "bg-1",
                BackgroundProcessStatus::Running,
            );
            process.origin_message_id = message;
            process.notify_on_exit = notify_on_exit;
            configure(&mut process);
            space
                .plane
                .store
                .processes()
                .insert_background_process(process)
                .await
                .unwrap();
            Self {
                space,
                bot,
                computer,
                owner_key,
            }
        }

        /// Returns the wake text of the queued ProcessEvent Run for one
        /// session.
        fn wake_input(&self, session: &str) -> Option<String> {
            self.wake_inputs(session).into_iter().next()
        }

        /// Returns every queued ProcessEvent Run input for one session, in
        /// state order. A reconciled end and a later confirmed exit can both
        /// hold one.
        fn wake_inputs(&self, session: &str) -> Vec<String> {
            let marker = format!("[background process {session}]");
            let state = self.space.state.read().unwrap();
            let mut inputs: Vec<(neha::seq::Seq, String)> = state
                .runs
                .values()
                .filter_map(|run| {
                    if run.origin != RunOrigin::ProcessEvent {
                        return None;
                    }
                    let input = run.input.as_deref()?;
                    (input.lines().next() == Some(marker.as_str()))
                        .then(|| (run.seq, input.to_owned()))
                })
                .collect();
            inputs.sort_by_key(|(seq, _)| *seq);
            inputs.into_iter().map(|(_, input)| input).collect()
        }
    }

    /// A coding agent's exit wake carries the scrubbed refined reply and
    /// session id instead of the raw NDJSON tail.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_exit_wake_delivers_the_scrubbed_conversation_turn() {
        let fixture = WakeFixture::open_coding(true).await;
        let plane = fixture.space.deps().plane.clone();
        let secret = "wake-conv-secret-661";
        let launch = Arc::new(LaunchSecrets {
            token: None,
            values: vec![secret.into()],
        });
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::clone(&launch)),
        );
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
        let link = fixture.space.plane.links.connect_with_version(
            fixture.computer,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        let turn = neha::coding_conversation::CodingConversationTurn {
            agent_session_id: Some("session-wake".to_owned()),
            prompt: Some("fix the build".to_owned()),
            replies: vec![format!("fixed with {secret}"), "all checks pass".to_owned()],
            status: neha::coding_conversation::CodingTurnStatus::Completed,
            ..neha::coding_conversation::CodingConversationTurn::default()
        };
        let reply = neha_computer::ProcessReply {
            watch_id: None,
            session: "bg-1".to_owned(),
            stdout: neha_computer::local::ProcessChunk::default(),
            stderr: neha_computer::local::ProcessChunk::default(),
            exited: true,
            exit_code: Some(0),
            signal: None,
            pty: false,
            screen: None,
            conversation: Some(turn),
            written: 0,
            note: None,
        };
        let responder = tokio::spawn(async move {
            let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
                .await
                .expect("the exit capture asks for the conversation")
                .expect("the link stays open");
            let HostFrame::ProcessPeek {
                id, session, view, ..
            } = frame
            else {
                panic!("expected ProcessPeek, got {frame:?}");
            };
            assert_eq!(session, "bg-1");
            assert_eq!(view, neha_computer::ProcessReadView::Conversation);
            link.deliver(
                id,
                crate::computer_link::Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(serde_json::to_string(&reply).unwrap()),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
        });
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("{\"type\":\"result\",\"raw\":\"RAW-NDJSON-TAIL\"}\n".to_owned()),
            },
        )
        .await;
        responder.await.unwrap();
        let input = fixture.wake_input("bg-1").expect("the exit wake is queued");
        assert!(
            input.contains("Coding agent session: session-wake"),
            "{input}"
        );
        assert!(input.contains("Status: completed"), "{input}");
        assert!(input.contains("Reply:\nfixed with [redacted]"), "{input}");
        assert!(input.contains("all checks pass"), "{input}");
        assert!(!input.contains(secret), "{input}");
        assert!(!input.contains("RAW-NDJSON-TAIL"), "{input}");
        assert!(!input.contains("Last output:"), "{input}");
        let stored = fixture
            .space
            .plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert!(stored.conversation_snapshot.is_some());
        assert_eq!(stored.agent_session_id.as_deref(), Some("session-wake"));
    }

    /// One Computer as the live State holds it, for startup reconciliation.
    fn computer_view(id: Id, kind: &str) -> neha_record::state::ComputerView {
        neha_record::state::ComputerView {
            id,
            paired: None,
            owner: Id::new(),
            kind: kind.to_owned(),
            online: true,
            working_dir: "/deployment/specific".to_owned(),
            name: kind.to_owned(),
            sharing: neha::record::ComputerSharing::Exclusive,
            space: false,
            screen_geometry: None,
            screen: true,
            supports_local_viewing: true,
            supports_local_control: true,
            screen_viewers: Some(0),
            app_control: true,
            permissions: Vec::new(),
            mcp_servers: None,
            mcp_error: None,
            asleep: false,
            starting: false,
            queued: None,
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            app_grants: Vec::new(),
            require_foreground_consent: None,
            update_policy: None,
            path_style: neha::folder::PathStyle::Posix,
            sandboxed: Some(true),
            granted_bots: Vec::new(),
            home_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
            update_status: None,
            update_target_version: None,
            update_target_build_id: None,
            update_capability: None,
            missing_capabilities: None,
            update_progress: None,
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
            desktop_power: None,
        }
    }

    /// A process-local Hosted Computer's rows died with the old Space process:
    /// startup tombstones them and removes their secrets. A channel Computer's
    /// rows stay for its reconnect's `ProcessSync`.
    #[tokio::test(flavor = "multi_thread")]
    async fn startup_tombstones_in_process_hosted_rows_and_keeps_channel_rows() {
        let (_dir, running, plane) = space().await;
        assert!(
            plane.in_process_hosted,
            "the test Space runs its Hosted sandboxes in process"
        );
        let hosted = Id::new();
        let local = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        {
            let mut state = plane.state.write().unwrap();
            state
                .computers
                .insert(hosted, computer_view(hosted, "hosted"));
            state.computers.insert(local, computer_view(local, "local"));
        }
        for (computer, session) in [(hosted, "h-1"), (local, "l-1")] {
            plane
                .store
                .processes()
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
            store_launch_secrets(
                plane.secrets.as_ref(),
                computer,
                session,
                &LaunchSecrets::default(),
            )
            .await
            .unwrap();
        }
        // An exited tombstone inside its retention window still answers reads
        // and wakes, so its launch rules must survive the restart too.
        plane
            .store
            .processes()
            .insert_background_process(row(
                local,
                bot,
                chat,
                acting,
                &owner,
                "l-exited",
                BackgroundProcessStatus::Exited,
            ))
            .await
            .unwrap();
        let exited_launch = LaunchSecrets {
            token: Some("bot-token-value".into()),
            values: vec!["vault-value".into()],
        };
        store_launch_secrets(plane.secrets.as_ref(), local, "l-exited", &exited_launch)
            .await
            .unwrap();

        startup_reconcile(&plane).await.unwrap();

        let hosted_row = plane
            .store
            .processes()
            .background_process(hosted, "h-1".to_owned())
            .await
            .unwrap()
            .expect("the tombstone stays readable");
        assert_eq!(
            hosted_row.status,
            BackgroundProcessStatus::Exited,
            "an in-process Hosted process did not survive the Space restart"
        );
        assert!(
            load_launch_secrets(plane.secrets.as_ref(), hosted, "h-1")
                .await
                .is_none(),
            "its launch rules die with it"
        );
        assert!(
            plane
                .process_sessions()
                .launch_secrets(hosted, "h-1")
                .is_none(),
            "no window resumes"
        );
        let local_row = plane
            .store
            .processes()
            .background_process(local, "l-1".to_owned())
            .await
            .unwrap()
            .expect("a channel Computer's row waits for its reconnect");
        assert_eq!(local_row.status, BackgroundProcessStatus::Running);
        assert!(
            plane
                .process_sessions()
                .launch_secrets(local, "l-1")
                .is_some(),
            "the sealed launch rules are rehydrated for the reconnect"
        );
        let hydrated = plane
            .process_sessions()
            .launch_secrets(local, "l-exited")
            .expect("an exited row keeps its launch rules for a later read");
        assert_eq!(hydrated.token.as_deref(), Some("bot-token-value"));
        assert_eq!(hydrated.values, vec!["vault-value".to_owned()]);
        running.shutdown().await;
    }

    /// A reconnect sync that names a buffered exit must leave the end to the
    /// `ProcessEnded` frame that follows it: recording an empty-snapshot end
    /// here would claim the deterministic wake command id first.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_with_a_pending_exit_leaves_the_end_to_the_exit_frame() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        for session in ["pending", "gone"] {
            plane
                .store
                .processes()
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
        }
        let deps = running.server.run_deps();
        on_sync(
            &deps,
            computer,
            vec![
                neha::computer::SyncedProcessSession {
                    bot: bot.to_string(),
                    owner_key: owner.clone(),
                    session: "pending".to_owned(),
                    pty: false,
                    running: false,
                    exit_code: None,
                    has_pending_exit_event: true,
                    stdout_cursor: 5,
                    stderr_cursor: 0,
                },
                neha::computer::SyncedProcessSession {
                    bot: bot.to_string(),
                    owner_key: owner,
                    session: "gone".to_owned(),
                    pty: false,
                    running: false,
                    exit_code: None,
                    has_pending_exit_event: false,
                    stdout_cursor: 3,
                    stderr_cursor: 0,
                },
            ],
        )
        .await;
        let pending = plane
            .store
            .processes()
            .background_process(computer, "pending".to_owned())
            .await
            .unwrap()
            .expect("the row stays until its exit frame");
        assert_eq!(
            pending.status,
            BackgroundProcessStatus::Running,
            "a buffered exit is applied by the frame that carries its snapshot"
        );
        let gone = plane
            .store
            .processes()
            .background_process(computer, "gone".to_owned())
            .await
            .unwrap()
            .expect("a vanished row is tombstoned");
        assert_eq!(
            gone.status,
            BackgroundProcessStatus::Exited,
            "a session with no buffered exit is recorded ended at the sync"
        );
        // Both windows were reconciled from the Computer's cursors, including
        // the signal-ended session the old sync filter skipped.
        assert_eq!(
            plane.process_sessions().model_cursors(computer, "pending"),
            (5, 0)
        );
        assert_eq!(
            plane.process_sessions().model_cursors(computer, "gone"),
            (3, 0)
        );
        running.shutdown().await;
    }

    /// A person's stop reaches the exit wake as a user stop: the kill signal
    /// is not reported as the cause, the session is closed to process_read,
    /// and the mark is consumed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_user_stop_reaches_the_exit_wake_as_a_user_stop() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("last words\n".to_owned()),
            },
        )
        .await;
        let input = fixture.wake_input("bg-1").expect("the exit wake is queued");
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(
            input.contains("Do not restart it unless the User asks"),
            "{input}"
        );
        assert!(
            input.contains("cannot be read with process_read"),
            "{input}"
        );
        assert!(input.contains("last words"), "{input}");
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(
            !input.contains("read the rest with process_read"),
            "{input}"
        );
        assert!(
            !input.contains("Use process_list and process_read"),
            "{input}"
        );
        assert!(
            !plane
                .process_sessions()
                .take_user_stopped(fixture.computer, "bg-1"),
            "the exit consumes the stop mark"
        );
    }

    /// A process that asked for no exit wake still consumes the stop mark, so
    /// a later natural exit cannot be reported as a user stop.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_user_stop_mark_is_consumed_without_an_exit_wake() {
        let fixture = WakeFixture::open(false).await;
        let plane = fixture.space.deps().plane.clone();
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        assert!(
            fixture.wake_input("bg-1").is_none(),
            "notify_on_exit=false queues no wake"
        );
        assert!(
            !plane
                .process_sessions()
                .take_user_stopped(fixture.computer, "bg-1"),
            "the mark is consumed before the notify_on_exit check"
        );
        let ended = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays as a tombstone");
        assert_eq!(ended.status, BackgroundProcessStatus::Exited);
    }

    /// A failed exit write must keep the session tracked so the next
    /// calibration sweep reconciles the end it could not record.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_exit_write_keeps_background_tracking_for_calibration() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::ZERO);
        fail_next_background_exit_write_for_test(fixture.computer, "bg-1");
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        assert!(
            plane
                .process_sessions()
                .is_active_background(fixture.computer, "bg-1"),
            "a failed exit write keeps the session counted as active"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(row.status, BackgroundProcessStatus::Running);
        assert!(
            fixture.wake_input("bg-1").is_none(),
            "no wake is queued without a recorded exit"
        );

        // The next calibration asks the Computer about the kept session and
        // records the end it missed.
        let removed = plane.process_sessions().reconcile_background(
            fixture.computer,
            &fixture.owner_key,
            &["bg-1".to_owned()],
            &[],
        );
        assert_eq!(removed, ["bg-1"]);
        for session in removed {
            ended_elsewhere(
                fixture.space.deps(),
                fixture.computer,
                session,
                "the Computer no longer holds this process",
            )
            .await;
        }
        plane
            .process_sessions()
            .wait_for_reconcile_finished(1)
            .await;
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert!(
            fixture.wake_input("bg-1").is_some(),
            "the calibration records the missed end wake"
        );
    }

    /// A stop reason the Computer already reported wins over the user-stop
    /// mark; only the mark is still consumed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_user_stop_keeps_an_existing_computer_stop_reason() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: None,
                stop_reason: Some("the Computer stopped it".to_owned()),
                snapshot: None,
            },
        )
        .await;
        let input = fixture.wake_input("bg-1").expect("the exit wake is queued");
        assert!(
            input.contains("ended by the Computer (the Computer stopped it)"),
            "{input}"
        );
        assert!(!input.contains("stopped directly by a user"), "{input}");
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(
            !plane
                .process_sessions()
                .take_user_stopped(fixture.computer, "bg-1"),
            "the mark is consumed even when the Computer's reason wins"
        );
    }

    /// A sync that leaves the end to a buffered exit frame keeps the stop mark
    /// for the frame that actually records the end.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_with_a_pending_exit_keeps_the_user_stop_mark() {
        let space = TestSpace::open().await;
        let plane = space.deps().plane.clone();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        for session in ["running", "pending", "gone"] {
            plane
                .store
                .processes()
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
            plane
                .process_sessions()
                .mark_user_stopped(computer, session);
        }
        let synced =
            |session: &str, running: bool, pending: bool| neha::computer::SyncedProcessSession {
                bot: bot.to_string(),
                owner_key: owner.clone(),
                session: session.to_owned(),
                pty: false,
                running,
                exit_code: None,
                has_pending_exit_event: pending,
                stdout_cursor: 0,
                stderr_cursor: 0,
            };
        on_sync(
            space.deps(),
            computer,
            vec![
                synced("running", true, false),
                synced("pending", false, true),
                synced("gone", false, false),
            ],
        )
        .await;
        let sessions = plane.process_sessions();
        assert!(
            sessions.take_user_stopped(computer, "running"),
            "a running sync must leave the mark for the real exit"
        );
        assert!(
            sessions.take_user_stopped(computer, "pending"),
            "a buffered exit must leave the mark to the ProcessEnded frame"
        );
        assert!(
            sessions.peek_user_stopped(computer, "gone"),
            "the reconciled branch that records the end leaves the mark for the late exit notice"
        );
    }

    /// Waits for one session to hold at least `count` queued ProcessEvent
    /// wake inputs. The reconciled path sleeps its (test-shortened) grace
    /// before waking; yielding avoids a wall-clock poll interval.
    async fn wait_for_wake_inputs(
        fixture: &WakeFixture,
        session: &str,
        count: usize,
    ) -> Vec<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let inputs = fixture.wake_inputs(session);
            if inputs.len() >= count {
                return inputs;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "waiting for {count} wake(s) of {session}, saw {}",
                inputs.len()
            );
            tokio::task::yield_now().await;
        }
    }

    /// The calibration and reconnect paths can record the end before an exit
    /// frame arrives. The reconciled wake reports the user stop without
    /// promising output it does not carry, and leaves the mark for a late
    /// confirmed exit.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reconciled_wake_reports_a_user_stop_without_promising_missing_output() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_millis(1));
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        ended_elsewhere(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
        )
        .await;
        let input = wait_for_wake_inputs(&fixture, "bg-1", 1).await.remove(0);
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(
            input.contains("Do not restart it unless the User asks"),
            "{input}"
        );
        assert!(
            input.contains("cannot be read with process_read"),
            "{input}"
        );
        assert!(!input.contains("final output is below"), "{input}");
        assert!(!input.contains("Last output"), "{input}");
        assert!(
            !input.contains("the Computer no longer holds this process"),
            "{input}"
        );
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(
            !input.contains("read the rest with process_read"),
            "{input}"
        );
        assert!(
            !input.contains("Use process_list and process_read"),
            "{input}"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a late confirmed exit still needs the stop mark"
        );
    }

    /// A real exit notice landing during the reconciling grace wins: one wake
    /// carries the final snapshot and the user-stop reason, and the deferred
    /// reconcile finds the row ended and does nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reconciled_end_yields_to_the_computers_exit_notice() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        // Hold the deferred reconciler back so the Computer's notice arrives
        // first without racing a wall clock.
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_secs(60));
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        // The missing sync has already stopped counting this session as
        // active work; only then does the reconcile path schedule its end.
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        ended_elsewhere(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
        )
        .await;
        let waiting = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays until the grace expires");
        assert_eq!(
            waiting.status,
            BackgroundProcessStatus::Running,
            "the deferred reconcile has not run inside the grace"
        );
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("last words\n".to_owned()),
            },
        )
        .await;
        let input = fixture.wake_input("bg-1").expect("the exit wake is queued");
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(input.contains("Its final output is below;"), "{input}");
        assert!(input.contains("last words"), "{input}");
        assert!(!input.contains("SIGKILL"), "{input}");
        // The deferred task runs this after its grace; the row is already
        // ended, so it records nothing and appends no wake.
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            1,
            "the deferred reconcile adds no wake after the real exit"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the stop mark"
        );
    }

    /// A real exit notice that arrives after the reconciling wake still
    /// appends its final snapshot under the ordinary wake id and keeps the
    /// user-stop reason from the mark the reconciled wake left behind, even
    /// after all eight automatic wakes were already spent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_exit_appends_final_output_after_a_reconciled_end() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_millis(1));
        for _ in 0..MAX_PROCESS_AUTO_WAKES {
            plane
                .store
                .processes()
                .bump_background_process_auto_wakes(fixture.computer, "bg-1".to_owned())
                .await
                .unwrap();
        }
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        ended_elsewhere(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
        )
        .await;
        let first = wait_for_wake_inputs(&fixture, "bg-1", 1).await.remove(0);
        assert!(
            first.contains("End: stopped directly by a user."),
            "{first}"
        );
        assert!(!first.contains("final output is below"), "{first}");
        assert!(!first.contains("late words"), "{first}");

        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("late words\n".to_owned()),
            },
        )
        .await;
        let inputs = wait_for_wake_inputs(&fixture, "bg-1", 2).await;
        let late = inputs
            .iter()
            .find(|input| input.contains("late words"))
            .expect("the late exit appends its final snapshot");
        assert!(late.contains("End: stopped directly by a user."), "{late}");
        assert!(late.contains("Its final output is below;"), "{late}");
        assert!(!late.contains("SIGKILL"), "{late}");
        assert!(
            late.contains("arrived late, after its end was already recorded"),
            "{late}"
        );
        assert!(
            !late.contains("A background process you started has ended."),
            "the late notice does not repeat the end notice: {late}"
        );
        assert!(
            !late.contains("Its output is kept"),
            "a closed session never promises its output stays readable: {late}"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the stop mark"
        );
    }

    /// Runs the confirmed-exit/reconciler race with the reconciler polled
    /// first (`on_ended_first == false`) or `on_ended` polled first.
    async fn confirmed_reconciler_race(on_ended_first: bool) {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        let ended = neha::computer::SessionEnded {
            bot: fixture.bot.to_string(),
            run: Id::new().to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(fixture.owner_key.clone()),
            exit_code: None,
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("late words\n".to_owned()),
        };
        if on_ended_first {
            let (_, _) = tokio::join!(
                on_ended(fixture.space.deps(), fixture.computer, ended),
                finish_reconciled_end(
                    fixture.space.deps(),
                    fixture.computer,
                    "bg-1".to_owned(),
                    "the Computer no longer holds this process",
                    token,
                ),
            );
        } else {
            let (_, _) = tokio::join!(
                finish_reconciled_end(
                    fixture.space.deps(),
                    fixture.computer,
                    "bg-1".to_owned(),
                    "the Computer no longer holds this process",
                    token,
                ),
                on_ended(fixture.space.deps(), fixture.computer, ended),
            );
        }
        let inputs = fixture.wake_inputs("bg-1");
        assert!(
            (1..=2).contains(&inputs.len()),
            "one transition path or both may wake: {inputs:?}"
        );
        for input in &inputs {
            assert!(
                input.contains("End: stopped directly by a user."),
                "every wake keeps the user-stop cause: {input}"
            );
            assert!(
                !input.contains("the Computer no longer holds this process"),
                "no wake falls back to the generic reason: {input}"
            );
            assert!(
                !input.contains("SIGKILL"),
                "the kill signal is never reported: {input}"
            );
        }
        let with_output: Vec<&String> = inputs
            .iter()
            .filter(|input| input.contains("late words"))
            .collect();
        assert_eq!(with_output.len(), 1, "the snapshot lands in one wake");
        assert!(
            with_output[0].contains("Its final output is below;"),
            "{:?}",
            with_output[0]
        );
        if !on_ended_first {
            assert_eq!(
                inputs.len(),
                2,
                "the reconciler and late notice both wake: {inputs:?}"
            );
            assert!(
                !inputs[0].contains("late words"),
                "the reconciled wake is appended before the late output: {inputs:?}"
            );
            assert!(
                inputs[1].contains("late words"),
                "the late output follows the reconciled wake: {inputs:?}"
            );
        }
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the stop mark"
        );
    }

    /// The Computer's confirmed exit and the reconciler can both start their
    /// terminal transition at once. Whichever is polled first, the snapshot is
    /// never dropped and both wakes tell the same user-stop story.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_confirmed_exit_and_a_reconciler_share_one_user_stop_cause() {
        confirmed_reconciler_race(false).await;
        confirmed_reconciler_race(true).await;
    }

    /// A confirmed exit that claims the gate before the reconciler records
    /// the row first; the reconciler then finds the row ended and adds no wake.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_exit_notice_that_claims_the_gate_first_leaves_the_reconciler_nothing() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(7),
                signal: None,
                stop_reason: None,
                snapshot: Some("final words\n".to_owned()),
            },
        )
        .await;
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            1,
            "the confirmed exit already recorded the end: {inputs:?}"
        );
        assert!(
            inputs[0].contains("A background process you started has ended."),
            "{}",
            inputs[0]
        );
        assert!(
            inputs[0].contains("End: stopped directly by a user."),
            "{}",
            inputs[0]
        );
        assert!(inputs[0].contains("final words"), "{}", inputs[0]);
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert_eq!(row.exit_code, Some(7), "the confirmed exit code is durable");
    }

    /// Runs the reconnect-sync/exit-notice race with the sync polled first
    /// (`on_ended_first == false`) or `on_ended` polled first.
    async fn reconnect_sync_ended_race(on_ended_first: bool) {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let synced = vec![neha::computer::SyncedProcessSession {
            bot: fixture.bot.to_string(),
            owner_key: fixture.owner_key.clone(),
            session: "bg-1".to_owned(),
            pty: false,
            running: false,
            exit_code: None,
            has_pending_exit_event: false,
            stdout_cursor: 0,
            stderr_cursor: 0,
        }];
        let ended = neha::computer::SessionEnded {
            bot: fixture.bot.to_string(),
            run: Id::new().to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(fixture.owner_key.clone()),
            exit_code: None,
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("late words\n".to_owned()),
        };
        if on_ended_first {
            let (_, _) = tokio::join!(
                on_ended(fixture.space.deps(), fixture.computer, ended),
                on_sync(fixture.space.deps(), fixture.computer, synced),
            );
        } else {
            let (_, _) = tokio::join!(
                on_sync(fixture.space.deps(), fixture.computer, synced),
                on_ended(fixture.space.deps(), fixture.computer, ended),
            );
        }
        let inputs = fixture.wake_inputs("bg-1");
        assert!(
            (1..=2).contains(&inputs.len()),
            "the sync or the exit notice may wake, and a late snapshot may follow: {inputs:?}"
        );
        for input in &inputs {
            assert!(
                input.contains("End: stopped directly by a user."),
                "every wake keeps the user-stop cause: {input}"
            );
            assert!(
                input.contains("Do not restart it unless the User asks"),
                "{input}"
            );
            assert!(
                input.contains("cannot be read with process_read"),
                "{input}"
            );
            assert!(!input.contains("SIGKILL"), "{input}");
            assert!(
                !input.contains("the Computer reconnected after the process ended"),
                "no wake falls back to the generic reason: {input}"
            );
        }
        let with_output: Vec<&String> = inputs
            .iter()
            .filter(|input| input.contains("late words"))
            .collect();
        assert_eq!(with_output.len(), 1, "the snapshot lands in one wake");
        assert!(
            with_output[0].contains("Its final output is below;"),
            "{:?}",
            with_output[0]
        );
        if inputs.len() == 2 {
            assert!(
                !inputs[0].contains("late words"),
                "the reconciled wake is appended before the late output: {inputs:?}"
            );
            assert!(
                inputs[1].contains("late words"),
                "the late output follows the reconciled wake: {inputs:?}"
            );
        }
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the terminal wake consumes the stop mark"
        );
    }

    /// A reconnect sync that records an ended session and the Computer's own
    /// exit notice both report the user stop; the exit notice's late snapshot
    /// is never dropped and both poll orders are covered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reconnect_sync_and_the_exit_notice_keep_one_user_stop_cause() {
        reconnect_sync_ended_race(false).await;
        reconnect_sync_ended_race(true).await;
    }

    /// A sync that records a user stop reports it once as a reconciled wake
    /// but keeps the mark: the Computer's late confirmed exit notice must
    /// still report the same user-stop cause rather than its kill signal.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_reconciled_end_keeps_the_stop_mark_for_the_late_confirmed_exit() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        on_sync(
            fixture.space.deps(),
            fixture.computer,
            vec![neha::computer::SyncedProcessSession {
                bot: fixture.bot.to_string(),
                owner_key: fixture.owner_key.clone(),
                session: "bg-1".to_owned(),
                pty: false,
                running: false,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: 0,
                stderr_cursor: 0,
            }],
        )
        .await;
        let first = fixture
            .wake_input("bg-1")
            .expect("the sync queues its reconciled wake");
        assert!(
            first.contains("End: stopped directly by a user."),
            "{first}"
        );
        assert!(!first.contains("SIGKILL"), "{first}");
        assert!(
            !first.contains("the Computer reconnected after the process ended"),
            "{first}"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a reconciled sync must leave the mark for a late confirmed exit"
        );
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("late words\n".to_owned()),
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            2,
            "the late confirmed exit appends its final output: {inputs:?}"
        );
        assert!(
            inputs[1].contains("late words"),
            "the late wake carries the final output: {inputs:?}"
        );
        assert!(
            inputs[1].contains("End: stopped directly by a user."),
            "the late wake keeps the user-stop cause: {inputs:?}"
        );
        assert!(
            !inputs[1].contains("SIGKILL"),
            "the kill signal is never reported: {inputs:?}"
        );
        assert!(
            !inputs[1].contains("the Computer reconnected after the process ended"),
            "the late wake keeps the user-stop story: {inputs:?}"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the mark"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
    }

    /// Closing the Space between the grace and the deferred write must record
    /// nothing: a Running row stays Running, no wake is queued, and in-memory
    /// session state keeps its active and user-stop entries.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_closed_plane_never_records_a_reconciled_end() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        plane
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            0,
        )
        .await;
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(row.status, BackgroundProcessStatus::Running);
        assert_eq!(row.exit_code, None);
        assert_eq!(row.exited_at, None);
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            0,
            "a closed plane queues no wake"
        );
        assert_eq!(
            plane.process_sessions().active(fixture.computer),
            1,
            "no half transition leaves the in-memory session inactive"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a closed plane consumes no user-stop mark"
        );
    }

    /// The other exit paths share the same close guard: a logout or fencing
    /// must never write a tombstone or wake after the plane closed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_closed_plane_drops_exit_notices_without_writing() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let mut second = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the fixture row");
        second.session_id = "bg-2".to_owned();
        plane
            .store
            .processes()
            .insert_background_process(second)
            .await
            .unwrap();
        plane
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(9),
                signal: None,
                stop_reason: None,
                snapshot: Some("late output\n".to_owned()),
            },
        )
        .await;
        wake_unregistered_exit(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the process ended before the Space registered it",
        )
        .await;
        on_sync(
            fixture.space.deps(),
            fixture.computer,
            vec![
                neha::computer::SyncedProcessSession {
                    bot: fixture.bot.to_string(),
                    owner_key: fixture.owner_key.clone(),
                    session: "bg-1".to_owned(),
                    pty: false,
                    running: true,
                    exit_code: None,
                    has_pending_exit_event: false,
                    stdout_cursor: 50,
                    stderr_cursor: 7,
                },
                neha::computer::SyncedProcessSession {
                    bot: fixture.bot.to_string(),
                    owner_key: fixture.owner_key.clone(),
                    session: "bg-2".to_owned(),
                    pty: false,
                    running: false,
                    exit_code: None,
                    has_pending_exit_event: false,
                    stdout_cursor: 3,
                    stderr_cursor: 0,
                },
            ],
        )
        .await;
        let sessions = plane.process_sessions();
        assert_eq!(
            sessions.active(fixture.computer),
            1,
            "a closed sync does not change the active count"
        );
        assert_eq!(
            sessions.model_cursors(fixture.computer, "bg-1"),
            (0, 0),
            "a closed sync does not reconcile read windows"
        );
        assert_eq!(
            sessions.active_background_processes().len(),
            1,
            "a closed sync leaves active background sessions unchanged"
        );
        for session in ["bg-1", "bg-2"] {
            let row = plane
                .store
                .processes()
                .background_process(fixture.computer, session.to_owned())
                .await
                .unwrap()
                .expect("the row stays");
            assert_eq!(
                row.status,
                BackgroundProcessStatus::Running,
                "{session} is not written after close"
            );
            assert_eq!(
                fixture.wake_inputs(session).len(),
                0,
                "{session} queues no wake after close"
            );
        }
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "neither guard consumes the user-stop mark"
        );
    }

    /// A confirmed exit notice that arrives after the reconciler recorded the
    /// end fills in its real exit code and refreshes clients, without moving
    /// the recorded exit instant or adding a wake for its empty snapshot.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_exit_backfills_its_exit_code_and_keeps_the_recorded_exit_instant() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let ended = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(ended.status, BackgroundProcessStatus::Exited);
        assert_eq!(ended.exit_code, None);
        let exited_at = ended
            .exited_at
            .expect("the reconciled end records its instant");
        assert_eq!(fixture.wake_inputs("bg-1").len(), 1);
        let recorded = fixture.wake_input("bg-1").expect("the reconciled wake");
        assert!(
            recorded.contains("End: stopped directly by a user."),
            "{recorded}"
        );
        assert!(
            plane
                .process_sessions()
                .user_stop_reported(fixture.computer, "bg-1"),
            "the reconciled wake that reported the user stop is remembered"
        );
        let mut changes = fixture.space.plane.links.background_changes();
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let backfilled = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(backfilled.exit_code, Some(137));
        assert_eq!(
            backfilled.exited_at,
            Some(exited_at),
            "a backfill keeps the original exit instant"
        );
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            1,
            "a late notice with no final output adds no second wake"
        );
        assert!(
            matches!(changes.try_recv(), Ok((computer, Some(_))) if computer == fixture.computer),
            "a successful backfill refreshes clients"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the suppressed late notice still consumes the stop mark"
        );
    }

    /// A generic reconciled wake recorded before a stop mark was inserted is
    /// remembered as not reporting the user stop. The empty exit notice then
    /// adds one confirmed user-stop wake instead of suppressing the cause.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_generic_reconciled_wake_is_followed_by_a_user_stop_wake_for_a_late_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let generic = fixture
            .wake_input("bg-1")
            .expect("the generic reconciled wake");
        assert!(
            generic
                .contains("End: ended by the Computer (the Computer no longer holds this process)"),
            "{generic}"
        );
        assert!(!generic.contains("stopped directly by a user"), "{generic}");
        // Simulate a stop mark inserted after the generic reconciled wake was
        // built (the race the terminal gate now also prevents).
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        assert!(
            !plane
                .process_sessions()
                .user_stop_reported(fixture.computer, "bg-1"),
            "the generic wake did not report the new stop mark"
        );
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            2,
            "the generic wake and the user-stop supplement both exist: {inputs:?}"
        );
        assert!(
            inputs[0].contains("the Computer no longer holds this process"),
            "the generic reconciled wake stays first: {inputs:?}"
        );
        assert!(
            inputs[1].contains("End: stopped directly by a user."),
            "the confirmed supplement reports the user stop: {inputs:?}"
        );
        assert!(!inputs[1].contains("SIGKILL"), "{:?}", inputs[1]);
        assert!(
            !inputs[1].contains("the Computer no longer holds this process"),
            "{:?}",
            inputs[1]
        );
        assert!(
            inputs[1].contains("A background process you started has ended."),
            "the supplement is an ordinary confirmed end wake: {:?}",
            inputs[1]
        );
        assert!(
            !inputs[1].contains("final output is below"),
            "an empty snapshot promises no output below: {:?}",
            inputs[1]
        );
        assert!(
            !inputs[1].contains("Last output"),
            "an empty snapshot appends no output block: {:?}",
            inputs[1]
        );
        assert!(
            !inputs[1].contains("Its output is kept"),
            "a user-stop wake never promises output stays readable: {:?}",
            inputs[1]
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the supplement consumes the stop mark"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
    }

    /// A transient wake-append failure keeps the user-stop mark so a later
    /// notice reports the user stop instead of falling back to the kill
    /// signal. A conflicting command id makes the append fail deterministically.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_wake_append_keeps_the_user_stop_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the fixture row");
        let (command, _) = wake_command(fixture.computer, "bg-1", ENDED_WAKE_TAG);
        plane
            .store
            .append(neha_record::store::AppendRequest::new(
                command,
                "conflicting-fingerprint".to_owned(),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(row.acting_user_id),
                    json!({"message": Id::new(), "chat": row.chat_id, "text": "conflict"}),
                )],
            ))
            .await
            .unwrap();
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("last words\n".to_owned()),
            },
        )
        .await;
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "the transient append failure recorded no wake"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the user-stop mark survives a transient wake append failure"
        );
        // Replaying the same exit with an empty snapshot must not mistake the
        // blocked command for a recorded wake or consume the mark.
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "the continued conflict still records no wake"
        );
        assert!(
            plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "a failed retry must not consume the user-stop mark"
        );
    }

    /// A row already ended without any recorded terminal wake (the previous
    /// append failed transiently or was lost) still gets one user-stop wake
    /// on the empty late notice, and consumes the mark only once that append
    /// settled.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_empty_exit_records_a_missing_terminal_wake_before_consuming_the_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        plane
            .store
            .processes()
            .mark_background_process_exited(fixture.computer, "bg-1".to_owned(), None, now_millis())
            .await
            .unwrap();
        assert!(
            !process_wake::terminal_wake_recorded(&plane, fixture.computer, "bg-1")
                .await
                .unwrap(),
            "no terminal wake was recorded in this fixture"
        );
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(137),
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let input = fixture
            .wake_input("bg-1")
            .expect("the missing terminal wake is recorded now");
        assert!(
            input.contains("A background process you started has ended."),
            "{input}"
        );
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(
            !input.contains("the Computer no longer holds this process"),
            "{input}"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the recorded wake consumes the mark"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
        // Repeating the empty late notice now sees the recorded terminal wake
        // and adds no second wake or mark change.
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some(" \n".to_owned()),
            },
        )
        .await;
        assert_eq!(
            fixture.wake_inputs("bg-1").len(),
            1,
            "a recorded terminal wake suppresses the repeat"
        );
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the mark stays consumed"
        );
    }

    /// A duplicate confirmed exit after the first one consumed the stop mark
    /// reuses the deterministic `ended` wake id: it neither appends a second
    /// wake nor loses the original user-stop cause or exit code.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_duplicate_confirmed_exit_reuses_the_ended_wake_and_keeps_the_stop_cause() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(5),
                signal: None,
                stop_reason: None,
                snapshot: Some("first words\n".to_owned()),
            },
        )
        .await;
        let first = fixture.wake_input("bg-1").expect("the confirmed wake");
        assert!(
            first.contains("End: stopped directly by a user."),
            "{first}"
        );
        assert!(first.contains("first words"), "{first}");
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the confirmed exit consumes the mark"
        );
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: None,
                signal: Some("SIGKILL".to_owned()),
                stop_reason: None,
                snapshot: Some("second words\n".to_owned()),
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            1,
            "a duplicate confirmed exit reuses the ended wake id: {inputs:?}"
        );
        assert_eq!(inputs[0], first, "the original wake is unchanged");
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(5), "the original exit code stays");
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
    }

    /// Two confirmed exit frames racing on the same session are serialized by
    /// the terminal gate: the later one sees the consumed mark and reuses the
    /// deterministic `ended` wake instead of appending a second wake.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_duplicate_confirmed_exits_share_one_user_stop_wake() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        let ended = || neha::computer::SessionEnded {
            bot: fixture.bot.to_string(),
            run: Id::new().to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(fixture.owner_key.clone()),
            exit_code: Some(137),
            signal: Some("SIGKILL".to_owned()),
            stop_reason: None,
            snapshot: Some("dup words\n".to_owned()),
        };
        let (_, _) = tokio::join!(
            on_ended(fixture.space.deps(), fixture.computer, ended()),
            on_ended(fixture.space.deps(), fixture.computer, ended()),
        );
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(
            inputs.len(),
            1,
            "the shared ended id appends one wake: {inputs:?}"
        );
        assert!(
            inputs[0].contains("End: stopped directly by a user."),
            "the single wake keeps the user-stop cause: {:?}",
            inputs[0]
        );
        assert!(inputs[0].contains("dup words"), "{:?}", inputs[0]);
        assert!(!inputs[0].contains("SIGKILL"), "{:?}", inputs[0]);
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the first confirmed exit consumed the mark"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(137));
    }

    /// A completed reconciled end releases its token, while a later schedule
    /// still receives a fresh current token.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_finished_reconcile_releases_its_token() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        let sessions = plane.process_sessions();
        sessions.opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        sessions.background_ended(fixture.computer, "bg-1");
        let token = sessions.begin_reconcile(fixture.computer, "bg-1");
        assert!(sessions.reconcile_current(fixture.computer, "bg-1", token));
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        assert!(
            !sessions.reconcile_current(fixture.computer, "bg-1", token),
            "a completed reconcile releases its token"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        let next = sessions.begin_reconcile(fixture.computer, "bg-1");
        assert!(
            sessions.reconcile_current(fixture.computer, "bg-1", next),
            "a later schedule still gets a fresh current token"
        );
    }

    /// A late natural exit with real final output wakes once more in explicit
    /// late-output language: it does not repeat the end notice or promise the
    /// output stays readable through process_read.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_natural_exit_wakes_with_late_output_language() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        let token = plane
            .process_sessions()
            .begin_reconcile(fixture.computer, "bg-1");
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            token,
        )
        .await;
        let first = fixture.wake_input("bg-1").expect("the reconciled wake");
        assert!(first.contains("A background process you started has ended."));
        assert!(!first.contains("final line"), "{first}");
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("final line\n".to_owned()),
            },
        )
        .await;
        let inputs = fixture.wake_inputs("bg-1");
        assert_eq!(inputs.len(), 2, "the late output adds one wake: {inputs:?}");
        let late = inputs
            .iter()
            .find(|input| input.contains("final line"))
            .expect("the late wake carries the final output");
        assert!(
            late.contains("arrived late, after its end was already recorded"),
            "{late}"
        );
        assert!(late.contains("End: exit code 0"), "{late}");
        assert!(
            !late.contains("A background process you started has ended."),
            "the late wake must not repeat the end notice: {late}"
        );
        assert!(
            !late.contains("Its output is kept"),
            "the late wake must not promise the output stays readable: {late}"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.exit_code, Some(0));
    }

    /// The exit notice may only add a tenth wake when it is the late-output
    /// supplement; ordinary confirmed and reconciled notices stay within the
    /// documented eight automatic wakes plus one final notice.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_a_late_output_wake_may_follow_a_reconciled_wake_at_the_budget_edge() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        for _ in 0..MAX_PROCESS_AUTO_WAKES {
            plane
                .store
                .processes()
                .bump_background_process_auto_wakes(fixture.computer, "bg-1".to_owned())
                .await
                .unwrap();
        }
        let ended = |stage, snapshot| process_wake::WakeKind::Ended {
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot,
            stage,
        };
        let reconciled = process_wake::enqueue(
            &plane,
            fixture.computer,
            "bg-1",
            ended(EndStage::Reconciled, None),
        )
        .await;
        assert!(
            matches!(reconciled, WakeOutcome::Queued(_)),
            "the reconciled end is the ninth wake"
        );
        let confirmed = process_wake::enqueue(
            &plane,
            fixture.computer,
            "bg-1",
            ended(EndStage::Confirmed, Some("x")),
        )
        .await;
        assert_eq!(
            confirmed,
            WakeOutcome::Refused,
            "an ordinary confirmed notice is not admitted after the ninth wake"
        );
        let late = process_wake::enqueue(
            &plane,
            fixture.computer,
            "bg-1",
            ended(EndStage::LateOutput, Some("late output\n")),
        )
        .await;
        assert!(
            matches!(late, WakeOutcome::Queued(_)),
            "the late-output supplement is admitted as the one exception"
        );
    }

    /// Even after all eight automatic silence wakes are spent (`watch_id ==
    /// None`) and the Space restarts cold from SQLite, a `notify_on_exit`
    /// process still records its final exit wake when the Computer reports it
    /// ended.
    #[tokio::test(flavor = "multi_thread")]
    async fn exit_wake_still_fires_after_eight_silence_wakes_and_space_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let message = Id::new();
        let owner_k = {
            let home = crate::home::Home::open_with_ticket_directory(
                dir.path(),
                dir.path().join("tickets"),
            )
            .unwrap();
            let running = crate::space::start::start(home, 0).await.unwrap();
            let signed_in = crate::server::test_support::sign_in(&running, "Ada").await;
            let account: crate::identity::Account =
                serde_json::from_value(signed_in["account"].clone()).unwrap();
            let owner = account.id;
            let owner_k = owner_key(chat, None, owner);
            let plane = running.server.plane.plane_holder();
            plane
                .store
                .append(neha_record::store::AppendRequest::new(
                    Id::new(),
                    "reopen-exit-wake-seed".to_owned(),
                    vec![
                        EventDraft::new(
                            EventKind::ComputerCreated,
                            Author::User(owner),
                            json!({
                                "computer": computer,
                                "owner": owner,
                                "kind": "local",
                                "workspace": "/tmp/workspace",
                            }),
                        ),
                        EventDraft::new(
                            EventKind::BotCreated,
                            Author::User(owner),
                            json!({
                                "bot": bot,
                                "owner": owner,
                                "name": "Scout",
                                "computer": computer,
                                "chat": chat,
                            }),
                        ),
                        EventDraft::new(
                            EventKind::ChatCreated,
                            Author::User(owner),
                            json!({"chat": chat, "owner": owner, "bot": bot}),
                        ),
                        EventDraft::new(
                            EventKind::MessageAdded,
                            Author::User(owner),
                            json!({"message": message, "chat": chat, "text": "run long job"}),
                        ),
                    ],
                ))
                .await
                .unwrap();

            let mut process = row(
                computer,
                bot,
                chat,
                owner,
                &owner_k,
                "bg-reopen",
                BackgroundProcessStatus::Running,
            );
            process.origin_message_id = message;
            process.notify_on_exit = true;
            process.watch_id = None;
            process.consecutive_auto_wakes = MAX_PROCESS_AUTO_WAKES;
            plane
                .store
                .processes()
                .insert_background_process(process)
                .await
                .unwrap();
            running.shutdown().await;
            owner_k
        };

        // Cold-reopen the Space on the same directory so in-memory session
        // state starts empty and the row is read back from SQLite.
        let home =
            crate::home::Home::open_with_ticket_directory(dir.path(), dir.path().join("tickets"))
                .unwrap();
        let reopened = crate::space::start::start(home, 0).await.unwrap();
        reopened.server.plane.runs.stop();
        let reopened_plane = reopened.server.plane.plane_holder();
        let stored_before = reopened_plane
            .store
            .processes()
            .background_process(computer, "bg-reopen".to_owned())
            .await
            .unwrap()
            .expect("background process row survives Space restart");
        assert_eq!(stored_before.consecutive_auto_wakes, MAX_PROCESS_AUTO_WAKES);
        assert_eq!(stored_before.watch_id, None);
        assert!(stored_before.notify_on_exit);

        let deps = crate::commands::bot_ports::run_deps(
            &reopened.server.plane,
            Arc::new(
                neha_model_client::ModelClient::new(neha_net::net::SecurityPolicy::default())
                    .unwrap(),
            ),
            Arc::new(()),
            neha_computer::local::DEFAULT_TIMEOUT,
        );
        on_ended(
            &deps,
            computer,
            neha::computer::SessionEnded {
                bot: bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-reopen".to_owned(),
                owner_key: Some(owner_k),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("finished cleanly\n".to_owned()),
            },
        )
        .await;

        assert!(
            process_wake::terminal_wake_recorded(&reopened_plane, computer, "bg-reopen")
                .await
                .unwrap(),
            "notify_on_exit must still queue the final exit wake after 8 silence wakes and Space reopen"
        );
        let stored_after = reopened_plane
            .store
            .processes()
            .background_process(computer, "bg-reopen".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored_after.status, BackgroundProcessStatus::Exited);
        assert_eq!(stored_after.exit_code, Some(0));

        let (command_id, _) = wake_command(computer, "bg-reopen", ENDED_WAKE_TAG);
        {
            let state = reopened_plane.state.read().unwrap();
            let queued = state
                .runs
                .values()
                .find(|run| run.command == command_id)
                .expect("exit wake RunQueued recorded in hot state");
            assert_eq!(queued.origin, RunOrigin::ProcessEvent);
            assert!(
                queued
                    .input
                    .as_deref()
                    .is_some_and(|text| text.contains("End: exit code 0")),
                "exit wake carries exit code 0: {:?}",
                queued.input
            );
        }

        reopened.shutdown().await;
    }

    /// An exit that overtook its start answer records its user-stop handoff
    /// through wake_unregistered_exit and consumes the mark once recorded.
    #[tokio::test(flavor = "multi_thread")]
    async fn wake_unregistered_exit_reports_the_user_stop_for_an_early_exit() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane
            .process_sessions()
            .background_ended(fixture.computer, "bg-1");
        let active = plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        assert!(
            !active,
            "the early end marks the late-registered session inactive"
        );
        plane
            .store
            .processes()
            .mark_background_process_exited(
                fixture.computer,
                "bg-1".to_owned(),
                Some(0),
                now_millis(),
            )
            .await
            .unwrap();
        plane
            .process_sessions()
            .mark_user_stopped(fixture.computer, "bg-1");
        wake_unregistered_exit(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the process ended before the Space registered it",
        )
        .await;
        let input = fixture
            .wake_input("bg-1")
            .expect("the unregistered exit wake is queued");
        assert!(
            input.contains("End: stopped directly by a user."),
            "{input}"
        );
        assert!(
            input.contains("Do not restart it unless the User asks"),
            "{input}"
        );
        assert!(!input.contains("SIGKILL"), "{input}");
        assert!(
            !plane
                .process_sessions()
                .peek_user_stopped(fixture.computer, "bg-1"),
            "the recorded wake consumes the stop mark"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert_eq!(row.exit_code, Some(0));
    }

    /// Without a user-stop mark, an unregistered early exit wakes with the
    /// registration reason and never promises output the wake does not carry.
    #[tokio::test(flavor = "multi_thread")]
    async fn wake_unregistered_exit_reports_its_reason_without_a_stop_mark() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane
            .store
            .processes()
            .mark_background_process_exited(
                fixture.computer,
                "bg-1".to_owned(),
                Some(0),
                now_millis(),
            )
            .await
            .unwrap();
        wake_unregistered_exit(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the process ended before the Space registered it",
        )
        .await;
        let input = fixture
            .wake_input("bg-1")
            .expect("the unregistered exit wake is queued");
        assert!(
            input.contains(
                "End: ended by the Computer (the process ended before the Space registered it)"
            ),
            "{input}"
        );
        assert!(!input.contains("Its output is kept"), "{input}");
        assert!(!input.contains("process_read"), "{input}");
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert_eq!(row.exit_code, Some(0));
    }

    /// A reconnect sync that omits a registered background session clears its
    /// active count immediately, so calibration and a repeated sync during the
    /// grace neither report it as work nor schedule another reconciling end.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sync_missing_end_clears_active_state_before_the_grace_expires() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane
            .process_sessions()
            .set_reconcile_exit_grace(Duration::from_millis(1));
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        assert_eq!(plane.process_sessions().active(fixture.computer), 1);
        on_sync(fixture.space.deps(), fixture.computer, Vec::new()).await;
        assert_eq!(
            plane.process_sessions().active(fixture.computer),
            0,
            "the missing session stops counting as active during the grace"
        );
        assert!(
            plane
                .process_sessions()
                .active_background_processes()
                .is_empty(),
            "calibration cannot count the missing session during the grace"
        );
        on_sync(fixture.space.deps(), fixture.computer, Vec::new()).await;
        let inputs = wait_for_wake_inputs(&fixture, "bg-1", 1).await;
        assert_eq!(inputs.len(), 1, "the missing end wakes once: {inputs:?}");
        assert!(
            inputs[0].contains("the Computer no longer holds this process"),
            "{}",
            inputs[0]
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
    }

    /// When a foreground `process_read` already collected a background
    /// process's terminal exit and drained both streams, a trailing `on_ended`
    /// notice records the exit code without appending a duplicate ProcessEvent
    /// wake.
    #[tokio::test(flavor = "multi_thread")]
    async fn foreground_collected_exit_suppresses_redundant_exit_wake() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        plane.process_sessions().opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        neha_bot::process_events::mark_foreground_exit_collected(
            &plane,
            fixture.computer,
            "bg-1",
            Some(fixture.owner_key.as_str()),
            Some(0),
        )
        .await;
        on_ended(
            fixture.space.deps(),
            fixture.computer,
            neha::computer::SessionEnded {
                bot: fixture.bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-1".to_owned(),
                owner_key: Some(fixture.owner_key.clone()),
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("done\n".to_owned()),
            },
        )
        .await;
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "foreground-collected exit must not append a duplicate ProcessEvent wake"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.status, BackgroundProcessStatus::Exited);
        assert_eq!(row.exit_code, Some(0));
    }

    /// A second silence watch is refused while a ProcessEvent Run for the same
    /// session is already Running (not only while Queued).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silence_watch_is_refused_while_same_session_wake_is_running() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        let watch = |watch_id| process_wake::WakeKind::WatchFired {
            watch_id,
            reason: neha::computer::WatchReason::Idle,
            snapshot: "still working\n",
        };
        assert_eq!(
            process_wake::enqueue(&plane, fixture.computer, "bg-1", watch(1))
                .await
                .queued_bot(),
            Some(fixture.bot),
            "first watch queues"
        );
        {
            let mut state = plane.state.write().unwrap();
            let run = state
                .runs
                .values_mut()
                .find(|run| run.origin == RunOrigin::ProcessEvent)
                .expect("queued wake");
            run.status = neha_record::state::RunStatus::Running;
        }
        assert_eq!(
            process_wake::enqueue(&plane, fixture.computer, "bg-1", watch(2)).await,
            WakeOutcome::Refused,
            "second watch is refused while the first ProcessEvent is Running"
        );
    }

    /// A running sync that arrives during the reconcile grace cancels the
    /// pending deferred end: after the grace the row stays Running, no wake
    /// is queued, and the session remains counted as active work.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_sync_cancels_a_pending_reconcile_before_the_grace_expires() {
        let fixture = WakeFixture::open(true).await;
        let plane = fixture.space.deps().plane.clone();
        let sessions = plane.process_sessions();
        sessions.set_reconcile_exit_grace(Duration::from_millis(60));
        sessions.opened_background(
            fixture.computer,
            fixture.bot,
            &fixture.owner_key,
            "bg-1",
            Some(Arc::new(LaunchSecrets::default())),
        );
        assert_eq!(sessions.active(fixture.computer), 1);
        let finished_before = sessions.reconcile_finished_count();
        // A missing sync schedules the deferred reconciled end and stops
        // counting the session active while the grace runs.
        on_sync(fixture.space.deps(), fixture.computer, Vec::new()).await;
        assert_eq!(sessions.active(fixture.computer), 0);
        // The Computer reconnects and reports the session still running well
        // inside the grace; the pending end must be invalidated and the
        // session counted active again.
        on_sync(
            fixture.space.deps(),
            fixture.computer,
            vec![neha::computer::SyncedProcessSession {
                bot: fixture.bot.to_string(),
                owner_key: fixture.owner_key.clone(),
                session: "bg-1".to_owned(),
                pty: false,
                running: true,
                exit_code: None,
                has_pending_exit_event: false,
                stdout_cursor: 0,
                stderr_cursor: 0,
            }],
        )
        .await;
        assert_eq!(sessions.active(fixture.computer), 1);
        // Wait for the deferred task to run and release its guard; a bounded
        // timeout turns a stuck/missing task into a failure instead of a
        // timing-dependent pass.
        tokio::time::timeout(
            Duration::from_secs(5),
            sessions.wait_for_reconcile_finished(finished_before + 1),
        )
        .await
        .expect("the deferred reconcile ran and finished");
        assert_eq!(
            sessions.reconcile_finished_count(),
            finished_before + 1,
            "exactly the scheduled deferred reconcile finished"
        );
        assert_eq!(
            sessions.active(fixture.computer),
            1,
            "the running sync keeps the session active"
        );
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "an active session is never tombstoned by a reconcile"
        );
        // A fresh token after the running sync also cannot write: the
        // reconciled end checks that the session is not active again.
        let fresh_after_sync = sessions.begin_reconcile(fixture.computer, "bg-1");
        finish_reconciled_end(
            fixture.space.deps(),
            fixture.computer,
            "bg-1".to_owned(),
            "the Computer no longer holds this process",
            fresh_after_sync,
        )
        .await;
        assert_eq!(
            sessions.active(fixture.computer),
            1,
            "the session stays active work"
        );
        assert!(
            fixture.wake_inputs("bg-1").is_empty(),
            "the stale reconcile queues no exit wake"
        );
        let row = plane
            .store
            .processes()
            .background_process(fixture.computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("the row stays");
        assert_eq!(
            row.status,
            BackgroundProcessStatus::Running,
            "the running session is not tombstoned"
        );
    }

    /// The bounded event queue protects the socket, but an exit must still land
    /// when the queue is full: the read loop hands it to this off-queue path.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_exit_the_event_queue_could_not_take_is_applied_off_queue() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        plane
            .store
            .processes()
            .insert_background_process(row(
                computer,
                bot,
                chat,
                acting,
                &owner,
                "bg-off-queue",
                BackgroundProcessStatus::Running,
            ))
            .await
            .unwrap();
        let scope = EventScope::from_deps(&running.server.run_deps());
        apply_exit_off_queue(
            scope,
            computer,
            neha::computer::SessionEnded {
                bot: bot.to_string(),
                run: Id::new().to_string(),
                session: "bg-off-queue".to_owned(),
                owner_key: Some(owner),
                exit_code: Some(2),
                signal: None,
                stop_reason: None,
                snapshot: None,
            },
        )
        .await;
        let ended = plane
            .store
            .processes()
            .background_process(computer, "bg-off-queue".to_owned())
            .await
            .unwrap()
            .expect("the row stays as a tombstone");
        assert_eq!(ended.status, BackgroundProcessStatus::Exited);
        assert_eq!(ended.exit_code, Some(2), "the off-queue exit is applied");
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_scoped_cascade_never_stops_another_owners_process() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let (chat_a, acting_a) = (Id::new(), Id::new());
        let (chat_b, acting_b) = (Id::new(), Id::new());
        let owner_a = owner_key(chat_a, None, acting_a);
        let owner_b = owner_key(chat_b, None, acting_b);
        for (chat, acting, owner, session) in [
            (chat_a, acting_a, &owner_a, "a-1"),
            (chat_b, acting_b, &owner_b, "b-1"),
        ] {
            plane
                .store
                .processes()
                .insert_background_process(row(
                    computer,
                    bot,
                    chat,
                    acting,
                    owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
        }
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
        running.server.plane.links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::CHANNEL_VERSION,
            None,
        );
        let selected = plane
            .store
            .processes()
            .background_process(computer, "a-1".to_owned())
            .await
            .unwrap()
            .expect("the selected row");
        cleanup(&plane).cascade(vec![selected]).await;
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), outgoing.recv())
            .await
            .expect("the Computer hears the scope")
            .expect("the link stays open");
        match frame {
            HostFrame::ProcessStopScope {
                bot: stopped_bot,
                owner_key,
                session,
            } => {
                assert_eq!(stopped_bot, bot.to_string());
                assert_eq!(
                    owner_key,
                    Some(owner_a.clone()),
                    "the scope names the owner whose rows this cascade deletes"
                );
                assert_eq!(session, None);
            }
            other => panic!("expected a scoped stop, got {other:?}"),
        }
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "a-1".to_owned())
                .await
                .unwrap()
                .is_none(),
            "the selected owner's row is gone"
        );
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "b-1".to_owned())
                .await
                .unwrap()
                .is_some(),
            "another owner's process on the same Bot and Computer survives"
        );
        running.shutdown().await;
    }

    /// Clearing a spent wake budget is one targeted UPDATE: a concurrent exit
    /// or cascade must never be overwritten by a stale full-row snapshot, and a
    /// deleted process must not be recreated as running without its secrets.
    #[tokio::test(flavor = "multi_thread")]
    async fn clearing_a_spent_wake_budget_never_resurrects_a_process() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        // One human Message answers every process in its ownership domain,
        // whichever Bot started it.
        for (row_bot, session, wakes) in [(bot, "bg-1", 8), (other_bot, "bg-2", 8)] {
            let mut process = row(
                computer,
                row_bot,
                chat,
                acting,
                &owner,
                session,
                BackgroundProcessStatus::Running,
            );
            process.consecutive_auto_wakes = wakes;
            plane
                .store
                .processes()
                .insert_background_process(process)
                .await
                .unwrap();
        }
        clear_auto_wakes(plane.store.backend(), chat, None, acting).await;
        for (session, wakes) in [("bg-1", 8), ("bg-2", 8)] {
            let process = plane
                .store
                .processes()
                .background_process(computer, session.to_owned())
                .await
                .unwrap()
                .expect("a running process stays readable");
            assert_eq!(
                process.consecutive_auto_wakes, 0,
                "{session} starts a fresh budget ({wakes} spent before)"
            );
        }
        plane
            .store
            .processes()
            .mark_background_process_exited(computer, "bg-1".to_owned(), Some(3), now_millis())
            .await
            .unwrap();
        clear_auto_wakes(plane.store.backend(), chat, None, acting).await;
        let after = plane
            .store
            .processes()
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .expect("an exited tombstone stays readable");
        assert_eq!(
            after.status,
            BackgroundProcessStatus::Exited,
            "the counter reset must not return an exited process to running"
        );
        assert_eq!(after.exit_code, Some(3));

        plane
            .store
            .processes()
            .delete_background_process(computer, "bg-1".to_owned())
            .await
            .unwrap();
        clear_auto_wakes(plane.store.backend(), chat, None, acting).await;
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "bg-1".to_owned())
                .await
                .unwrap()
                .is_none(),
            "a deleted process is not recreated by the counter reset"
        );
        running.shutdown().await;
    }

    /// The durable row records the generation the Computer's reply names, so a
    /// fired frame for an older watch cannot disarm the current one.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_real_watch_generation_is_stored_and_cleared_by_id() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        plane
            .store
            .processes()
            .insert_background_process(row(
                computer,
                bot,
                chat,
                acting,
                &owner,
                "bg-1",
                BackgroundProcessStatus::Running,
            ))
            .await
            .unwrap();
        record_watch_request(&plane, computer, "bg-1", Some(7), Some(20), Some(300)).await;
        let armed = plane
            .store
            .processes()
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (armed.watch_id, armed.watch_idle_secs, armed.watch_max_secs),
            (Some(7), Some(20), Some(300))
        );
        record_watch_request(&plane, computer, "bg-1", Some(8), Some(40), Some(900)).await;
        assert_eq!(
            plane
                .store
                .processes()
                .clear_background_process_watch(computer, "bg-1".to_owned(), 7)
                .await
                .unwrap(),
            0,
            "a late frame for the old generation changes nothing"
        );
        assert_eq!(
            plane
                .store
                .processes()
                .clear_background_process_watch(computer, "bg-1".to_owned(), 8)
                .await
                .unwrap(),
            1
        );
        let cleared = plane
            .store
            .processes()
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                cleared.watch_id,
                cleared.watch_idle_secs,
                cleared.watch_max_secs
            ),
            (None, None, Some(900))
        );
        running.shutdown().await;
    }

    /// The fired-watch lookup and the buffering are not one atomic step: a
    /// start can insert and flush in between. The buffered notice must survive
    /// that window and be consumed exactly once when the row appears.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_early_watch_survives_the_start_flush_window() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        plane.process_sessions().note_early_watch(
            computer,
            "bg-1",
            7,
            WatchReason::Idle,
            Some("waiting"),
        );
        // No row yet: the second look must leave the notice queued.
        flush_early_watch_if_recorded(&plane, computer, "bg-1").await;
        assert!(
            plane
                .process_sessions()
                .take_early_watch(computer, "bg-1")
                .is_some(),
            "an early watch is not dropped while the row is missing"
        );
        plane.process_sessions().note_early_watch(
            computer,
            "bg-1",
            7,
            WatchReason::Idle,
            Some("waiting"),
        );
        let mut row = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "bg-1",
            BackgroundProcessStatus::Running,
        );
        row.watch_id = Some(7);
        row.watch_idle_secs = Some(5);
        row.watch_max_secs = Some(10);
        plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        flush_early_watch_if_recorded(&plane, computer, "bg-1").await;
        assert!(
            plane
                .process_sessions()
                .take_early_watch(computer, "bg-1")
                .is_none(),
            "the start's flush consumes the notice exactly once"
        );
        let cleared = plane
            .store
            .processes()
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                cleared.watch_id,
                cleared.watch_idle_secs,
                cleared.watch_max_secs
            ),
            (None, None, Some(10)),
            "the spent generation is cleared after the wake while watch_max_secs stays for renewals"
        );
        running.shutdown().await;
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cascade_deletes_rows_and_sealed_launch_rules() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        let session = "bg-1";
        plane
            .store
            .processes()
            .insert_background_process(row(
                computer,
                bot,
                chat,
                acting,
                &owner,
                session,
                BackgroundProcessStatus::Running,
            ))
            .await
            .unwrap();
        let launch = Arc::new(LaunchSecrets {
            token: Some("run-token".into()),
            values: vec!["vault-value".into()],
        });
        store_launch_secrets(plane.secrets.as_ref(), computer, session, &launch)
            .await
            .unwrap();
        plane.process_sessions().opened_background(
            computer,
            bot,
            &owner,
            session,
            Some(Arc::clone(&launch)),
        );
        assert!(
            plane
                .process_sessions()
                .launch_secrets(computer, session)
                .is_some()
        );

        cleanup(&plane).bot(bot).await;

        assert!(
            plane
                .store
                .processes()
                .background_processes_for_bot(bot)
                .await
                .unwrap()
                .is_empty(),
            "the durable row is gone"
        );
        assert!(
            load_launch_secrets(plane.secrets.as_ref(), computer, session)
                .await
                .is_none(),
            "the sealed launch rules are gone"
        );
        assert!(
            plane
                .process_sessions()
                .launch_secrets(computer, session)
                .is_none(),
            "the read window is gone"
        );
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_user_message_clears_only_its_own_wake_budget() {
        let (_dir, running, plane) = space().await;
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        let other_owner = owner_key(chat, None, Id::new());
        let mut mine = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "bg-1",
            BackgroundProcessStatus::Running,
        );
        mine.consecutive_auto_wakes = 8;
        let mut theirs = row(
            computer,
            bot,
            chat,
            acting,
            &other_owner,
            "bg-2",
            BackgroundProcessStatus::Running,
        );
        theirs.consecutive_auto_wakes = 5;
        plane
            .store
            .processes()
            .insert_background_process(mine)
            .await
            .unwrap();
        plane
            .store
            .processes()
            .insert_background_process(theirs)
            .await
            .unwrap();

        clear_auto_wakes(plane.store.backend(), chat, None, acting).await;

        let mine = plane
            .store
            .processes()
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mine.consecutive_auto_wakes, 0, "a human Message resets");
        let theirs = plane
            .store
            .processes()
            .background_process(computer, "bg-2".to_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            theirs.consecutive_auto_wakes, 5,
            "another owner's process keeps its spent budget"
        );
        running.shutdown().await;
    }

    /// Each cascade entry names its own rows: a Conversation's processes, one
    /// Bot's processes on one Computer, one acting User's processes, or one
    /// Computer's processes. A broader cleanup must never leave a sibling
    /// behind, and a narrower one must not take it.
    /// When a Worker drains or runs out of credit, the processes it ran can
    /// never be resumed: their rows and sealed rules leave with the Worker.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drained_computer_reaps_its_background_rows_and_secrets() {
        let (_dir, running, plane) = space().await;
        let deps = EventScope::from_deps(&running.server.run_deps())
            .upgrade()
            .expect("the test Space's dependencies are alive");
        let computer = Id::new();
        let other = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        for (target, session) in [(computer, "bg-1"), (other, "bg-2")] {
            plane
                .store
                .processes()
                .insert_background_process(row(
                    target,
                    bot,
                    chat,
                    acting,
                    &owner,
                    session,
                    BackgroundProcessStatus::Running,
                ))
                .await
                .unwrap();
            store_launch_secrets(
                plane.secrets.as_ref(),
                target,
                session,
                &LaunchSecrets::default(),
            )
            .await
            .unwrap();
        }

        reap_computer(&deps, computer, "the Hosted Computer was stopped").await;

        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "bg-1".to_owned())
                .await
                .unwrap()
                .is_none(),
            "the drained Computer's process row is gone"
        );
        assert!(
            load_launch_secrets(plane.secrets.as_ref(), computer, "bg-1")
                .await
                .is_none(),
            "its sealed launch rules are gone"
        );
        assert!(
            plane
                .store
                .processes()
                .background_process(other, "bg-2".to_owned())
                .await
                .unwrap()
                .is_some(),
            "another Computer's process stays"
        );
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_cascade_entry_scopes_exactly_its_own_rows() {
        let (_dir, running, plane) = space().await;
        let c1 = Id::new();
        let c2 = Id::new();
        let b1 = Id::new();
        let b2 = Id::new();
        let ch1 = Id::new();
        let ch2 = Id::new();
        let u1 = Id::new();
        let u2 = Id::new();
        let o1 = owner_key(ch1, None, u1);
        let o2 = owner_key(ch2, None, u2);
        let rows = || {
            vec![
                row(c1, b1, ch1, u1, &o1, "s1", BackgroundProcessStatus::Running),
                row(c1, b1, ch2, u2, &o2, "s2", BackgroundProcessStatus::Running),
                row(c2, b2, ch1, u1, &o1, "s3", BackgroundProcessStatus::Running),
            ]
        };
        let remaining = |plane: Arc<PlaneHolder>| async move {
            let all = plane
                .store
                .processes()
                .background_processes_all()
                .await
                .unwrap();
            all.into_iter()
                .map(|row| row.session_id)
                .collect::<Vec<_>>()
        };
        let insert = |plane: Arc<PlaneHolder>, rows: Vec<BackgroundProcessRow>| async move {
            for row in rows {
                plane
                    .store
                    .processes()
                    .insert_background_process(row)
                    .await
                    .unwrap();
            }
        };

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).chat(ch1).await;
        assert_eq!(
            remaining(Arc::clone(&plane)).await,
            vec!["s2".to_owned()],
            "a Board or Group cascade takes only its Conversation's processes"
        );

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).bot_on_computer(b1, c1).await;
        assert_eq!(
            remaining(Arc::clone(&plane)).await,
            vec!["s3".to_owned()],
            "a Bot move or narrowed access takes only that Bot on that Computer"
        );

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).acting_user(u1).await;
        assert_eq!(
            remaining(Arc::clone(&plane)).await,
            vec!["s2".to_owned()],
            "a Member's departure takes every process their access authorized"
        );

        insert(Arc::clone(&plane), rows()).await;
        cleanup(&plane).computer(c2).await;
        let left = remaining(Arc::clone(&plane)).await;
        assert!(
            !left.contains(&"s3".to_owned())
                && left.contains(&"s1".to_owned())
                && left.contains(&"s2".to_owned()),
            "a Computer reset, stop, or delete takes only that Computer: {left:?}"
        );
        running.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_expired_hosted_process_and_its_secrets_are_reaped() {
        // The live server starts a 250ms background sweep. That sweep races
        // this case's explicit sweep, and can remove the row before the test
        // stores its secrets, leaving them behind. Exercise the same plane
        // stores through the command fixture, without the periodic sweeper.
        let space = TestSpace::open().await;
        let plane = space.deps().plane.clone();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let owner = owner_key(chat, None, acting);
        let mut expired = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "expired",
            BackgroundProcessStatus::Running,
        );
        expired.expires_at = Some(now_millis() - 1_000);
        let mut live = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "live",
            BackgroundProcessStatus::Running,
        );
        live.expires_at = Some(now_millis() + 3_600_000);
        let mut old_exit = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "old-exit",
            BackgroundProcessStatus::Exited,
        );
        old_exit.exited_at = Some(now_millis() - 8 * 86_400_000);
        let mut old_snapshot_exit = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "old-snapshot-exit",
            BackgroundProcessStatus::Exited,
        );
        old_snapshot_exit.exited_at = Some(now_millis() - 8 * 86_400_000);
        old_snapshot_exit.conversation_snapshot =
            Some(r#"{"prompt":"design","replies":["done"],"status":"completed"}"#.to_owned());
        let mut one_hour_exit = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "one-hour-exit",
            BackgroundProcessStatus::Exited,
        );
        one_hour_exit.exited_at = Some(now_millis() - 3_600_000);
        let mut new_exit = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "new-exit",
            BackgroundProcessStatus::Exited,
        );
        new_exit.exited_at = Some(now_millis());
        for row in [
            expired,
            live,
            old_exit,
            old_snapshot_exit,
            one_hour_exit,
            new_exit,
        ] {
            plane
                .store
                .processes()
                .insert_background_process(row)
                .await
                .unwrap();
        }
        store_launch_secrets(
            plane.secrets.as_ref(),
            computer,
            "expired",
            &LaunchSecrets::default(),
        )
        .await
        .unwrap();
        store_launch_secrets(
            plane.secrets.as_ref(),
            computer,
            "old-snapshot-exit",
            &LaunchSecrets::default(),
        )
        .await
        .unwrap();
        store_launch_secrets(
            plane.secrets.as_ref(),
            computer,
            "one-hour-exit",
            &LaunchSecrets::default(),
        )
        .await
        .unwrap();

        sweep(Arc::clone(&plane)).await;

        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "expired".to_owned())
                .await
                .unwrap()
                .is_none(),
            "a Hosted lifetime that ran out is reaped"
        );
        assert!(
            load_launch_secrets(plane.secrets.as_ref(), computer, "expired")
                .await
                .is_none(),
            "its sealed launch rules leave with it"
        );
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "live".to_owned())
                .await
                .unwrap()
                .is_some(),
            "a process still inside its lifetime stays"
        );
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "old-exit".to_owned())
                .await
                .unwrap()
                .is_none(),
            "an exited tombstone past the 7-day metadata retention is reaped"
        );
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "old-snapshot-exit".to_owned())
                .await
                .unwrap()
                .is_some(),
            "an exited coding row with a stored conversation snapshot survives past 7 days"
        );
        assert!(
            load_launch_secrets(plane.secrets.as_ref(), computer, "old-snapshot-exit")
                .await
                .is_none(),
            "retained snapshot rows still scrub sealed launch secrets past 30 minutes"
        );
        assert!(
            plane
                .process_sessions()
                .is_launch_secrets_scrubbed(computer, "old-snapshot-exit"),
            "scrubbed snapshot rows are marked so later sweeps skip redundant deletes"
        );
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "one-hour-exit".to_owned())
                .await
                .unwrap()
                .is_some(),
            "an exited row inside the 7-day metadata retention stays copyable"
        );
        assert!(
            load_launch_secrets(plane.secrets.as_ref(), computer, "one-hour-exit")
                .await
                .is_none(),
            "sealed launch secrets still clear after the 30-minute output-buffer window"
        );
        assert!(
            plane
                .store
                .processes()
                .background_process(computer, "new-exit".to_owned())
                .await
                .unwrap()
                .is_some(),
            "a fresh tombstone keeps the final exit readable"
        );
        delete_launch_secrets(plane.secrets.as_ref(), computer, "live").await;
    }

    #[tokio::test]
    async fn renewing_a_silence_watch_without_max_secs_preserves_the_existing_ceiling() {
        let space = TestSpace::open().await;
        let plane = space.deps().plane.clone();
        let (computer, bot, chat, acting) = (Id::new(), Id::new(), Id::new(), Id::new());
        let owner = owner_key(chat, None, acting);
        let mut proc_row = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "watch-keep-max",
            BackgroundProcessStatus::Running,
        );
        proc_row.watch_id = Some(1);
        proc_row.watch_idle_secs = Some(180);
        proc_row.watch_max_secs = Some(1800);
        plane
            .store
            .processes()
            .insert_background_process(proc_row)
            .await
            .unwrap();

        // Exercise the real post-fire renewal path: firing clears the spent
        // watch generation first, then the wake Run renews with only idle_secs.
        assert_eq!(
            plane
                .store
                .processes()
                .clear_background_process_watch(computer, "watch-keep-max".to_owned(), 1)
                .await
                .unwrap(),
            1
        );

        neha_bot::process_events::record_watch_request(
            &plane,
            computer,
            "watch-keep-max",
            Some(2),
            Some(180),
            None,
        )
        .await;

        let updated = plane
            .store
            .processes()
            .background_process(computer, "watch-keep-max".to_owned())
            .await
            .unwrap()
            .expect("process row present");
        assert_eq!(updated.watch_id, Some(2));
        assert_eq!(updated.watch_idle_secs, Some(180));
        assert_eq!(
            updated.watch_max_secs,
            Some(1800),
            "renewing a fired watch without watch_max_secs preserves the previously configured ceiling"
        );
    }

    #[tokio::test]
    async fn explicit_disarm_preserves_custom_watch_max_secs_across_rearm() {
        let space = TestSpace::open().await;
        let plane = space.deps().plane.clone();
        let (computer, bot, chat, acting) = (Id::new(), Id::new(), Id::new(), Id::new());
        let owner = owner_key(chat, None, acting);
        let mut proc_row = row(
            computer,
            bot,
            chat,
            acting,
            &owner,
            "watch-disarm-keep-max",
            BackgroundProcessStatus::Running,
        );
        proc_row.watch_id = Some(1);
        proc_row.watch_idle_secs = Some(120);
        proc_row.watch_max_secs = Some(1500);
        plane
            .store
            .processes()
            .insert_background_process(proc_row)
            .await
            .unwrap();

        // Explicit disarm (`watch_idle_secs: Some(0)`) clears the active watch
        // generation and idle timeout while keeping the custom 1500s ceiling.
        neha_bot::process_events::record_watch_request(
            &plane,
            computer,
            "watch-disarm-keep-max",
            Some(0),
            Some(0),
            None,
        )
        .await;

        let disarmed = plane
            .store
            .processes()
            .background_process(computer, "watch-disarm-keep-max".to_owned())
            .await
            .unwrap()
            .expect("process row present");
        assert_eq!(disarmed.watch_id, None);
        assert_eq!(disarmed.watch_idle_secs, None);
        assert_eq!(
            disarmed.watch_max_secs,
            Some(1500),
            "explicit disarm must preserve the configured watch_max_secs ceiling"
        );

        // Re-arming later with only `watch_idle_secs` still inherits 1500s.
        neha_bot::process_events::record_watch_request(
            &plane,
            computer,
            "watch-disarm-keep-max",
            Some(2),
            Some(90),
            None,
        )
        .await;

        let rearmed = plane
            .store
            .processes()
            .background_process(computer, "watch-disarm-keep-max".to_owned())
            .await
            .unwrap()
            .expect("process row present");
        assert_eq!(rearmed.watch_id, Some(2));
        assert_eq!(rearmed.watch_idle_secs, Some(90));
        assert_eq!(
            rearmed.watch_max_secs,
            Some(1500),
            "re-arming after an explicit disarm must retain the custom 1500s ceiling"
        );
    }
}

/// Private compaction through the real Model protocol adapter and a
/// Deployment-scoped meter: the protocol retries without tools before the
/// deployment sanitizes an upstream error.
mod compaction {
    use std::sync::Arc;

    use neha::surface::ProviderProtocol;
    use neha_loop::model::{Message as LoopMessage, ToolSpec};

    use crate::commands::bot_ports::BareModelClient;
    use crate::config::SecurityPolicy;
    use neha_bot::ports::BotModelPort;
    use neha_bot::run::journal::{Compactor, FlushedNote};
    use neha_model_client::ModelClient;

    /// A private-call test server that records every request body.
    async fn recording_server(
        reply: impl Fn(usize) -> axum::response::Response + Send + Sync + 'static,
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::{Arc, Mutex};

        use axum::Router;
        use axum::body::Bytes;
        use axum::routing::post;

        let recorded = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&recorded);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts = Arc::clone(&calls);
        let reply = Arc::new(reply);
        let app = Router::new().route(
            "/v1/responses",
            post(move |body: Bytes| {
                let seen = Arc::clone(&seen);
                let attempts = Arc::clone(&attempts);
                let reply = Arc::clone(&reply);
                async move {
                    seen.lock()
                        .unwrap()
                        .push(serde_json::from_slice(&body).unwrap());
                    let attempt = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (*reply)(attempt)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        (format!("http://{address}/v1"), recorded, task)
    }

    /// One Responses stream whose text is the given content.
    fn responses_stream(text: &str) -> axum::response::Response {
        use axum::body::Body;
        use axum::http::header::CONTENT_TYPE;
        use axum::response::Response;

        let body = format!(
            "data: {}\n\ndata: {}\n\n",
            serde_json::json!({"type": "response.output_text.delta", "delta": text}),
            serde_json::json!({
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "output": [],
                    "usage": {"input_tokens": 1, "output_tokens": 1},
                },
            })
        );
        Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(body))
            .unwrap()
    }

    fn flush_tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "read_file".to_owned(),
            description: "Read a file.".to_owned(),
            parameters: serde_json::json!({"type": "object"}),
        }]
    }

    fn flush_compactor<'a>(model: &'a dyn BotModelPort, base_url: String) -> Compactor<'a> {
        Compactor {
            model_port: model,
            run: neha::id::Id::new(),
            base_url,
            api_key: "sk-test".to_owned(),
            model: "test-model".to_owned(),
            provider: "test-provider".to_owned(),
            vendor: None,
            provider_scope: neha::usage::ProviderScope::Space,
            protocol: ProviderProtocol::OpenAiResponses,
            thinking: None,
            run_thinking: None,
            reads_images: true,
            context_window: 0,
            model_max_output: 4_096,
            budget: None,
            meter: None,
            cache_key: Some("neha:cache".to_owned()),
            on_rate_limit: None,
            overflow_attempted: false,
        }
    }

    /// A Deployment-scoped meter, so `SpaceModel` would sanitize an upstream
    /// 400 instead of exposing its field names.
    struct DeploymentMeter;

    impl neha_record::billing::UsageMeter for DeploymentMeter {
        fn scope(&self) -> neha::usage::ProviderScope {
            neha::usage::ProviderScope::Deployment
        }

        fn begin_attempt(
            &self,
            _estimate: neha_record::billing::CallEstimate,
        ) -> neha_record::billing::BoxMeterFuture<
            '_,
            Result<Option<neha_record::billing::ReservationGuard>, String>,
        > {
            Box::pin(async { Ok(None) })
        }

        fn record_attempt(
            &self,
            _attempt: u32,
            _usage: neha::usage::Usage,
            _reported_cost_micro_usd: Option<u64>,
        ) -> neha_record::billing::BoxMeterFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    #[tokio::test]
    async fn a_deployment_flush_degrades_tool_choice_inside_the_protocol() {
        use axum::http::StatusCode;
        use axum::response::IntoResponse;

        let (base, recorded, task) = recording_server(|attempt| {
            if attempt == 0 {
                (
                    StatusCode::BAD_REQUEST,
                    axum::Json(serde_json::json!({"error": {
                        "message": "Unsupported parameter: tool_choice",
                        "param": "tool_choice",
                        "code": "unknown_parameter",
                    }})),
                )
                    .into_response()
            } else {
                responses_stream(r#"[{"text": "the retry writes a lasting fact"}]"#)
            }
        })
        .await;
        let client = ModelClient::new(SecurityPolicy::default()).unwrap();
        let port = BareModelClient(client);
        let mut compactor = flush_compactor(&port, base);
        compactor.meter = Some(Arc::new(DeploymentMeter));

        let notes = compactor
            .flush(&[LoopMessage::user("hello")], &flush_tools())
            .await;
        assert_eq!(
            notes,
            [FlushedNote {
                text: "the retry writes a lasting fact".to_owned(),
                replaces: Vec::new(),
            }],
            "the flush reads the notes from the retried request"
        );

        let bodies = recorded.lock().unwrap();
        assert_eq!(
            bodies.len(),
            2,
            "the protocol adapter retries once; compaction adds no attempt"
        );
        assert_eq!(bodies[0]["tool_choice"], "none");
        assert_eq!(bodies[1]["prompt_cache_key"], "neha:cache");
        assert!(
            bodies[1].get("tool_choice").is_none() && bodies[1].get("tools").is_none(),
            "the fallback sends no tools it cannot forbid: {}",
            bodies[1]
        );
        task.abort();
    }
}
