//! Work progress clears through the real Space command surface.

use super::super::*;
use super::test_support::*;
use neha_loop::RecordedCall as LoopCall;
use neha_loop::tools::PlanCall;
use neha_record::state::StateAccess as _;
use sqlx::Connection as _;

struct WorkPlanSpace {
    space: TestSpace,
    owner: crate::identity::Account,
    member: crate::identity::Account,
    stranger: crate::identity::Account,
    bot: Id,
    chat: Id,
    group: Id,
    board: Id,
}

fn session() -> crate::identity::Session {
    crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

async fn execute(
    space: &TestSpace,
    account: &crate::identity::Account,
    command_id: Id,
    call: CommandCall,
) -> Result<Outcome, crate::error::ApiError> {
    crate::commands::execute(&space.context(), account, &session(), command_id, call).await
}

impl WorkPlanSpace {
    async fn open() -> Self {
        let space = TestSpace::open().await;
        let owner_id = Id::new();
        let member_id = Id::new();
        let stranger_id = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let chat = Id::new();
        let group = Id::new();
        let board = Id::new();
        let by_owner = Author::User(owner_id);
        let drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                by_owner,
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(member_id),
                json!({"display_name": "Bob", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(stranger_id),
                json!({"display_name": "Eve", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                by_owner,
                json!({
                    "computer": computer,
                    "owner": owner_id,
                    "kind": "hosted",
                    "workspace": "/tmp/work-progress",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                by_owner,
                json!({
                    "bot": bot,
                    "owner": owner_id,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                by_owner,
                json!({"chat": chat, "owner": owner_id, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                by_owner,
                json!({"group": group, "owner": owner_id, "name": "Launch"}),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                by_owner,
                json!({
                    "group": group,
                    "member": {"kind": "user", "id": member_id},
                    "added_by": owner_id,
                }),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                by_owner,
                json!({
                    "group": group,
                    "member": {"kind": "bot", "id": bot},
                    "added_by": owner_id,
                }),
            ),
            EventDraft::new(
                EventKind::BoardCreated,
                by_owner,
                json!({
                    "board": board,
                    "owner": owner_id,
                    "name": "Roadmap",
                    "standalone": true,
                    "claimants": [],
                    "tags": [],
                }),
            ),
            EventDraft::new(
                EventKind::BoardGrantSet,
                by_owner,
                json!({
                    "board": board,
                    "principal": {"kind": "user", "id": member_id},
                    "role": "post",
                }),
            ),
            EventDraft::new(
                EventKind::BoardGrantSet,
                by_owner,
                json!({
                    "board": board,
                    "principal": {"kind": "bot", "id": bot},
                    "role": "post",
                }),
            ),
        ];
        space
            .record(Id::new(), "work-plan:seed", drafts, json!({}))
            .await;
        Self {
            space,
            owner: crate::identity::Account {
                id: owner_id,
                ..account(true)
            },
            member: crate::identity::Account {
                id: member_id,
                ..account(false)
            },
            stranger: crate::identity::Account {
                id: stranger_id,
                ..account(false)
            },
            bot,
            chat,
            group,
            board,
        }
    }

    async fn message(&self, chat: Id, author: Id, text: &str) -> Id {
        let message = Id::new();
        self.space
            .record(
                Id::new(),
                &format!("work-plan:message:{message}"),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(author),
                    json!({"message": message, "chat": chat, "text": text}),
                )],
                json!({}),
            )
            .await;
        message
    }

    async fn plan_run(
        &self,
        chat: Id,
        root: Id,
        thread: Option<Id>,
        entries: serde_json::Value,
        finish: bool,
    ) -> Id {
        let run = Id::new();
        let command = Id::new();
        let bot = Author::Bot(self.bot);
        let queued = json!({
            "run": run,
            "chat": chat,
            "bot": self.bot,
            "command": command,
            "message": root,
        });
        let mut plan_data = json!({
            "chat": chat,
            "run": run,
            "step": 1,
            "call": "plan-call",
            "entries": entries,
        });
        if let Some(thread) = thread {
            plan_data["thread"] = json!(thread);
        }
        let mut drafts = vec![
            EventDraft::new(EventKind::RunQueued, bot, queued).acting(self.owner.id),
            EventDraft::new(
                EventKind::RunStarted,
                bot,
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": self.bot,
                    "command": command,
                    "message": root,
                }),
            )
            .acting(self.owner.id),
            EventDraft::new(
                EventKind::RunReply,
                bot,
                json!({
                    "run": run,
                    "step": 1,
                    "content": null,
                    "calls": [{
                        "call": "plan-call",
                        "tool": neha::tool::PLAN,
                        "arguments": {"entries": entries},
                    }],
                    "usage": null,
                }),
            )
            .acting(self.owner.id),
            EventDraft::new(EventKind::PlanUpdated, bot, plan_data).acting(self.owner.id),
        ];
        if finish {
            drafts.push(
                EventDraft::new(
                    EventKind::RunFinished,
                    bot,
                    json!({
                        "run": run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                    }),
                )
                .acting(self.owner.id),
            );
        }
        self.space
            .record(
                Id::new(),
                &format!("work-plan:run:{run}"),
                drafts,
                json!({}),
            )
            .await;
        run
    }

    async fn active_run(&self, container: Id, root: Id) -> Id {
        let run = Id::new();
        let command = Id::new();
        let bot = Author::Bot(self.bot);
        let data = json!({
            "run": run,
            "chat": container,
            "bot": self.bot,
            "command": command,
            "message": root,
        });
        self.space
            .record(
                Id::new(),
                &format!("work-plan:active-run:{run}"),
                vec![
                    EventDraft::new(EventKind::RunQueued, bot, data.clone()).acting(self.owner.id),
                    EventDraft::new(EventKind::RunStarted, bot, data).acting(self.owner.id),
                ],
                json!({}),
            )
            .await;
        run
    }

    async fn reply_plan(&self, run: Id, entries: serde_json::Value) {
        self.space
            .record(
                Id::new(),
                &format!("work-plan:reply:{run}"),
                vec![
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(self.bot),
                        json!({
                            "run": run,
                            "step": 1,
                            "content": null,
                            "calls": [{
                                "call": "plan-call",
                                "tool": neha::tool::PLAN,
                                "arguments": {"entries": entries},
                            }],
                            "usage": null,
                        }),
                    )
                    .acting(self.owner.id),
                ],
                json!({}),
            )
            .await;
    }

    fn recorder<'a>(
        &'a self,
        model: &'a dyn neha_bot::ports::BotModelPort,
        container: Id,
        thread: Option<Id>,
        run: Id,
        calls: Vec<LoopCall>,
    ) -> neha_bot::run::RunRecorder<'a, 'a> {
        let (mut template, conversation) = {
            let state = self.space.plane.state.read().unwrap();
            let template = pending(&state, self.bot, self.chat, self.owner.id);
            let conversation = if state.is_threaded_container(container) {
                if state.groups.contains_key(&container) {
                    neha_record::state::ConversationView::Group(state.groups[&container].clone())
                } else {
                    neha_record::state::ConversationView::Board(state.boards[&container].clone())
                }
            } else {
                neha_record::state::ConversationView::Chat(state.chats[&container].clone())
            };
            (template, conversation)
        };
        template.run = run;
        template.chat = conversation;
        template.thread_id = thread;
        let protocol = neha_bot::run::provider_protocol(&template.provider).unwrap();
        let log = neha_bot::run::RunLog {
            plane: self.space.deps().plane.as_ref(),
            deps: self.space.deps(),
            bot: self.bot,
            acting: self.owner.id,
            run,
            chat: container,
            cwd: None,
            access: AccessView::default(),
            cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
            card_locks: std::sync::Arc::new(
                std::sync::Mutex::new(std::collections::HashMap::new()),
            ),
            attempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            parts: neha_bot::run::PromptParts {
                bot_name: template.bot.name.clone(),
                bot: self.bot,
                chat: container,
                run,
                acting: self.owner.id,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: HashMap::new(),
                capabilities: neha_bot::run::PromptCapabilities::default(),
                runtime: self.space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        };
        let mut call_index = neha_bot::run::CallIndex::default();
        call_index.remember(1, &calls);
        neha_bot::run::RunRecorder {
            log,
            model_name: template.model.name.clone(),
            thinking_level: template.thinking,
            reasoning_redactor: None,
            call_index,
            mcp: Default::default(),
            identities: HashMap::new(),
            created_bots: Default::default(),
            pending_control_request: None,
            recorded_control_request_wait: false,
            meter: None,
            compactor: neha_bot::run::Compactor::new(model, &template, protocol),
            trusted_mcp: Default::default(),
            tainted: false,
            external_taint: false,
            instruction: Default::default(),
            web_search: None,
            visible_text_seen: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            steer_preempt_debounce: neha_bot::run::journal::DEFAULT_STEER_PREEMPT_DEBOUNCE,
            task_reminder: Default::default(),
        }
    }

    async fn event_count(&self) -> i64 {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(self.space.home.db_path())
            .create_if_missing(false);
        let mut connection = sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
        count
    }

    async fn last_event(&self) -> (String, String, Option<String>, String) {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(self.space.home.db_path())
            .create_if_missing(false);
        let mut connection = sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap();
        let row: (String, String, Option<String>, String) = sqlx::query_as(
            "SELECT kind, author, acting, data FROM events ORDER BY seq DESC LIMIT 1",
        )
        .fetch_one(&mut connection)
        .await
        .unwrap();
        connection.close().await.unwrap();
        row
    }
}

#[tokio::test]
async fn work_plan_clear_clears_a_chat_keeps_history_and_replays() {
    let fixture = WorkPlanSpace::open().await;
    let root = fixture
        .message(fixture.chat, fixture.owner.id, "hello")
        .await;
    fixture
        .plan_run(
            fixture.chat,
            root,
            None,
            json!([
                {"title": "Read the request", "state": "done", "note": "read"},
                {"title": "Write the answer", "state": "doing"},
            ]),
            true,
        )
        .await;
    assert!(
        fixture.space.state.read().unwrap().chats[&fixture.chat]
            .work_plan
            .is_some(),
        "the fixture starts with a Chat work plan"
    );
    let before = fixture.event_count().await;
    let command_id = Id::new();
    let call = CommandCall::WorkPlanClear {
        chat: fixture.chat,
        thread: None,
    };
    let outcome = execute(&fixture.space, &fixture.owner, command_id, call.clone())
        .await
        .unwrap();
    assert_eq!(outcome.result["chat"], json!(fixture.chat));
    assert_eq!(outcome.result["cleared"], json!(true));
    assert!(outcome.result.get("thread").is_none());
    assert_eq!(fixture.event_count().await, before + 1);
    let (kind, author, acting, data) = fixture.last_event().await;
    assert_eq!(kind, "neha.work_plan.updated");
    let author: serde_json::Value = serde_json::from_str(&author).unwrap();
    assert_eq!(author, json!({"kind": "user", "id": fixture.owner.id}));
    assert_eq!(acting, None);
    let data: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["chat"], json!(fixture.chat));
    assert_eq!(data["entries"], json!([]));
    assert!(data.get("run").is_none());
    {
        let state = fixture.space.state.read().unwrap();
        let chat = &state.chats[&fixture.chat];
        assert!(chat.work_plan.is_none());
        assert!(chat.work_plan_summary.is_none());
        assert!(chat.plan.is_none());
    }
    // The clear keeps the Chat's Messages and replays without a second event.
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(fixture.space.home.db_path())
        .create_if_missing(false);
    let mut connection = sqlx::SqliteConnection::connect_with(&options)
        .await
        .unwrap();
    let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE chat_id = ?")
        .bind(fixture.chat.to_string())
        .fetch_one(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();
    assert_eq!(messages, 1, "clearing progress keeps history");
    let replay = execute(&fixture.space, &fixture.owner, command_id, call)
        .await
        .unwrap();
    assert_eq!(replay.result, outcome.result);
    assert_eq!(fixture.event_count().await, before + 1);

    // A new clear after the surface is already empty records nothing.
    let after_clear = fixture.event_count().await;
    let outcome = execute(
        &fixture.space,
        &fixture.owner,
        Id::new(),
        CommandCall::WorkPlanClear {
            chat: fixture.chat,
            thread: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["cleared"], json!(true));
    assert_eq!(outcome.committed, None);
    assert!(outcome.events.is_empty());
    assert_eq!(fixture.event_count().await, after_clear);
}

#[tokio::test]
async fn work_plan_clear_refuses_active_runs_task_threads_and_non_readers() {
    let fixture = WorkPlanSpace::open().await;
    let chat_root = fixture
        .message(fixture.chat, fixture.owner.id, "hello")
        .await;
    fixture
        .plan_run(
            fixture.chat,
            chat_root,
            None,
            json!([{"title": "Work", "state": "doing"}]),
            false,
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.owner,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.chat,
                thread: None,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert!(error.message().contains("owns its progress"));
    assert!(
        fixture.space.state.read().unwrap().chats[&fixture.chat]
            .work_plan
            .is_some(),
        "a refused clear leaves the plan in place"
    );

    let group_root = fixture
        .message(fixture.group, fixture.owner.id, "start")
        .await;
    fixture
        .plan_run(
            fixture.group,
            group_root,
            Some(group_root),
            json!([{"title": "Work", "state": "doing"}]),
            false,
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.owner,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.group,
                thread: Some(group_root),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert!(error.message().contains("owns its progress"));

    // A Task-bound Thread refuses and points at the Task's lifecycle.
    let task_root = fixture
        .message(fixture.group, fixture.owner.id, "task")
        .await;
    let task = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:task",
            vec![EventDraft::new(
                EventKind::TaskCreated,
                Author::User(fixture.owner.id),
                json!({
                    "task": task,
                    "group": fixture.group,
                    "root_message": task_root,
                    "owner": fixture.owner.id,
                    "state": "ready",
                }),
            )],
            json!({}),
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.owner,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.group,
                thread: Some(task_root),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert!(error.message().contains("bound to a Task"));

    // A finished Task keeps its Thread bound and still refuses the clear.
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:complete-task",
            vec![
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(fixture.bot),
                    json!({
                        "task": task,
                        "state": "completed",
                        "run": null,
                        "bot": null,
                        "by": fixture.owner.id,
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.owner,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.group,
                thread: Some(task_root),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert!(error.message().contains("bound to a Task"));

    // A queued or waiting Run owns the Thread's progress just like a running
    // one; neither has written a plan, so the refusal precedes the empty-plan
    // short-circuit.
    for (root, wait) in [
        (
            fixture
                .message(fixture.group, fixture.owner.id, "queued")
                .await,
            false,
        ),
        (
            fixture
                .message(fixture.group, fixture.owner.id, "waiting")
                .await,
            true,
        ),
    ] {
        let run = Id::new();
        let command = Id::new();
        let data = json!({
            "run": run,
            "chat": fixture.group,
            "bot": fixture.bot,
            "command": command,
            "message": root,
        });
        let mut drafts = vec![
            EventDraft::new(EventKind::RunQueued, Author::Bot(fixture.bot), data.clone())
                .acting(fixture.owner.id),
        ];
        if wait {
            drafts.push(
                EventDraft::new(EventKind::RunStarted, Author::Bot(fixture.bot), data)
                    .acting(fixture.owner.id),
            );
            drafts.push(
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(fixture.bot),
                    json!({"run": run, "reason": "control"}),
                )
                .acting(fixture.owner.id),
            );
        }
        fixture
            .space
            .record(
                Id::new(),
                &format!("work-plan:active-{run}"),
                drafts,
                json!({}),
            )
            .await;
        let error = refused(
            execute(
                &fixture.space,
                &fixture.owner,
                Id::new(),
                CommandCall::WorkPlanClear {
                    chat: fixture.group,
                    thread: Some(root),
                },
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::Conflict);
        assert!(error.message().contains("owns its progress"));
    }

    // A Group needs its Thread, a 1:1 Chat has none, and a Thread must belong
    // to the named container.
    for call in [
        CommandCall::WorkPlanClear {
            chat: fixture.group,
            thread: None,
        },
        CommandCall::WorkPlanClear {
            chat: fixture.chat,
            thread: Some(chat_root),
        },
        CommandCall::WorkPlanClear {
            chat: fixture.board,
            thread: Some(task_root),
        },
    ] {
        let error = refused(execute(&fixture.space, &fixture.owner, Id::new(), call).await);
        assert_eq!(error.code(), ErrorCode::NotFound);
    }

    // Only a reader may clear: a non-member sees no Chat, Thread, or Board.
    for call in [
        CommandCall::WorkPlanClear {
            chat: fixture.chat,
            thread: None,
        },
        CommandCall::WorkPlanClear {
            chat: fixture.group,
            thread: Some(group_root),
        },
        CommandCall::WorkPlanClear {
            chat: fixture.board,
            thread: Some(Id::new()),
        },
        CommandCall::WorkPlanClear {
            chat: Id::new(),
            thread: None,
        },
    ] {
        let error = refused(execute(&fixture.space, &fixture.stranger, Id::new(), call).await);
        assert_eq!(error.code(), ErrorCode::NotFound);
    }
}

#[tokio::test]
async fn work_plan_clear_clears_plain_group_and_board_threads() {
    let fixture = WorkPlanSpace::open().await;
    let group_root = fixture
        .message(fixture.group, fixture.owner.id, "start")
        .await;
    fixture
        .plan_run(
            fixture.group,
            group_root,
            Some(group_root),
            json!([
                {"title": "Draft", "state": "done", "note": "written"},
                {"title": "Review", "state": "pending"},
            ]),
            true,
        )
        .await;
    let outcome = execute(
        &fixture.space,
        &fixture.member,
        Id::new(),
        CommandCall::WorkPlanClear {
            chat: fixture.group,
            thread: Some(group_root),
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["thread"], json!(group_root));
    assert_eq!(outcome.result["cleared"], json!(true));
    let thread = fixture
        .space
        .plane
        .store
        .reader()
        .thread(Some(fixture.group), group_root)
        .await
        .unwrap()
        .expect("the Group Thread");
    assert!(thread.work_plan.is_none());
    assert!(thread.work_plan_summary.is_none());

    let board_root = fixture
        .message(fixture.board, fixture.owner.id, "start")
        .await;
    fixture
        .plan_run(
            fixture.board,
            board_root,
            Some(board_root),
            json!([{"title": "Plan", "state": "doing"}]),
            true,
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.stranger,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.board,
                thread: Some(board_root),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);
    let outcome = execute(
        &fixture.space,
        &fixture.member,
        Id::new(),
        CommandCall::WorkPlanClear {
            chat: fixture.board,
            thread: Some(board_root),
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["chat"], json!(fixture.board));
    assert_eq!(outcome.result["thread"], json!(board_root));
    let thread = fixture
        .space
        .plane
        .store
        .reader()
        .thread(Some(fixture.board), board_root)
        .await
        .unwrap()
        .expect("the Board Thread");
    assert!(thread.work_plan.is_none());
    assert!(thread.work_plan_summary.is_none());
    let (kind, author, acting, _) = fixture.last_event().await;
    assert_eq!(kind, "neha.work_plan.updated");
    let author: serde_json::Value = serde_json::from_str(&author).unwrap();
    assert_eq!(author, json!({"kind": "user", "id": fixture.member.id}));
    assert_eq!(acting, None);
}

#[tokio::test]
async fn work_plan_clear_refuses_read_only_members_and_archived_surfaces() {
    let fixture = WorkPlanSpace::open().await;
    let reader_id = Id::new();
    let reader = crate::identity::Account {
        id: reader_id,
        ..account(false)
    };
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:reader",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(reader_id),
                    json!({"display_name": "Reader", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(fixture.owner.id),
                    json!({
                        "group": fixture.group,
                        "principal": {"kind": "user", "id": reader_id},
                        "role": "read",
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(fixture.owner.id),
                    json!({
                        "board": fixture.board,
                        "principal": {"kind": "user", "id": reader_id},
                        "role": "read",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let group_root = fixture
        .message(fixture.group, fixture.owner.id, "group work")
        .await;
    fixture
        .plan_run(
            fixture.group,
            group_root,
            Some(group_root),
            json!([{"title": "Group work", "state": "doing"}]),
            true,
        )
        .await;
    let board_root = fixture
        .message(fixture.board, fixture.owner.id, "board work")
        .await;
    fixture
        .plan_run(
            fixture.board,
            board_root,
            Some(board_root),
            json!([{"title": "Board work", "state": "doing"}]),
            true,
        )
        .await;
    for (chat, thread) in [(fixture.group, group_root), (fixture.board, board_root)] {
        let error = refused(
            execute(
                &fixture.space,
                &reader,
                Id::new(),
                CommandCall::WorkPlanClear {
                    chat,
                    thread: Some(thread),
                },
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::Forbidden);
        let thread = fixture
            .space
            .plane
            .store
            .reader()
            .thread(Some(chat), thread)
            .await
            .unwrap()
            .expect("the Thread");
        assert!(
            thread.work_plan.is_some(),
            "a read-only member cannot clear the plan"
        );
    }

    // An archived Thread refuses the clear.
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:archive-thread",
            vec![EventDraft::new(
                EventKind::ThreadArchived,
                Author::User(fixture.owner.id),
                json!({
                    "chat": fixture.group,
                    "thread": group_root,
                    "archived": true,
                    "source": "manual",
                }),
            )],
            json!({}),
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.owner,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.group,
                thread: Some(group_root),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.message(), "the Thread is archived");

    // An archived Group or Board refuses the clear.
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:archive-group",
            vec![EventDraft::new(
                EventKind::GroupArchived,
                Author::User(fixture.owner.id),
                json!({"group": fixture.group, "archived": true}),
            )],
            json!({}),
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.owner,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.group,
                thread: Some(group_root),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.message(), "the Group is archived");
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:archive-board",
            vec![EventDraft::new(
                EventKind::BoardArchived,
                Author::User(fixture.owner.id),
                json!({"board": fixture.board, "archived": true}),
            )],
            json!({}),
        )
        .await;
    let error = refused(
        execute(
            &fixture.space,
            &fixture.owner,
            Id::new(),
            CommandCall::WorkPlanClear {
                chat: fixture.board,
                thread: Some(board_root),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.message(), "the Board is archived");
}

#[tokio::test]
async fn recorder_writes_a_plain_thread_but_refuses_a_task_assigned_to_another_bot() {
    let fixture = WorkPlanSpace::open().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let call = LoopCall {
        call: "plan-call".to_owned(),
        tool: neha::tool::PLAN.to_owned(),
        arguments: json!({"entries": []}),
        ..LoopCall::default()
    };
    let entries = json!([
        {"title": "Read the logs", "state": "done", "note": "found the cause"},
        {"title": "Ship the fix", "state": "doing"},
    ]);
    let plan_request = PlanCall {
        entries: serde_json::from_value(entries.clone()).unwrap(),
    };

    // A plain Group Thread accepts the active Run's write.
    let root = fixture
        .message(fixture.group, fixture.owner.id, "start")
        .await;
    let run = fixture.active_run(fixture.group, root).await;
    fixture.reply_plan(run, entries.clone()).await;
    let before = fixture.event_count().await;
    let mut recorder = fixture.recorder(&model, fixture.group, Some(root), run, vec![call.clone()]);
    let output = neha_loop::Recorder::plan(&mut recorder, 1, &call, &plan_request)
        .await
        .unwrap();
    assert_eq!(output.text, "Plan updated: 1 of 2 done.");
    assert_eq!(fixture.event_count().await, before + 1);
    let thread = fixture
        .space
        .plane
        .store
        .reader()
        .thread(Some(fixture.group), root)
        .await
        .unwrap()
        .expect("the Thread");
    assert_eq!(
        thread.work_plan.as_ref().unwrap().entries,
        plan_request.entries
    );
    assert_eq!(
        thread.work_plan.as_ref().unwrap().updated_by,
        Some(fixture.bot)
    );

    // A Task-bound Thread assigned to another Bot refuses, records its
    // answer, and changes no work progress.
    let task_root = fixture
        .message(fixture.group, fixture.owner.id, "task")
        .await;
    let task_run = fixture.active_run(fixture.group, task_root).await;
    fixture.reply_plan(task_run, entries.clone()).await;
    let task = Id::new();
    let other_bot = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:assigned-task",
            vec![EventDraft::new(
                EventKind::TaskCreated,
                Author::User(fixture.owner.id),
                json!({
                    "task": task,
                    "group": fixture.group,
                    "root_message": task_root,
                    "owner": fixture.owner.id,
                    "assignee": other_bot,
                    "state": "ready",
                }),
            )],
            json!({}),
        )
        .await;
    let before = fixture.event_count().await;
    let mut recorder = fixture.recorder(
        &model,
        fixture.group,
        Some(task_root),
        task_run,
        vec![call.clone()],
    );
    let output = neha_loop::Recorder::plan(&mut recorder, 1, &call, &plan_request)
        .await
        .unwrap();
    let refusal = "The plan was not changed: this Task is assigned to another Bot.";
    assert_eq!(output.text, refusal);
    assert_eq!(fixture.event_count().await, before + 1);
    let (kind, author, acting, data) = fixture.last_event().await;
    assert_eq!(kind, "neha.memory.answered");
    let author: serde_json::Value = serde_json::from_str(&author).unwrap();
    assert_eq!(author, json!({"kind": "bot", "id": fixture.bot}));
    assert_eq!(acting, Some(fixture.owner.id.to_string()));
    let data: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["run"], json!(task_run));
    assert_eq!(data["step"], json!(1));
    assert_eq!(data["call"], json!("plan-call"));
    assert_eq!(data["answer"], json!(refusal));
    let thread = fixture
        .space
        .plane
        .store
        .reader()
        .thread(Some(fixture.group), task_root)
        .await
        .unwrap()
        .expect("the Task Thread");
    assert!(thread.work_plan.is_none());

    // Replaying the call returns the recorded refusal even after the Task is
    // reassigned to this Bot: it must not write a plan now.
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:reassign-task",
            vec![EventDraft::new(
                EventKind::TaskUpdated,
                Author::User(fixture.owner.id),
                json!({"task": task, "assignee": fixture.bot}),
            )],
            json!({}),
        )
        .await;
    let after_reassign = fixture.event_count().await;
    let replay = neha_loop::Recorder::plan(&mut recorder, 1, &call, &plan_request)
        .await
        .unwrap();
    assert_eq!(replay.text, refusal);
    assert_eq!(fixture.event_count().await, after_reassign);
    let thread = fixture
        .space
        .plane
        .store
        .reader()
        .thread(Some(fixture.group), task_root)
        .await
        .unwrap()
        .expect("the Task Thread");
    assert!(thread.work_plan.is_none());

    // Recovery replays the same refusal and leaves the work surface alone.
    let replay = {
        let state = fixture.space.state.read().unwrap();
        neha_record::state::ReplayState::from_snapshot(
            (*state).clone(),
            neha_record::state::ColdSnapshot::default(),
        )
    };
    let run_view = replay
        .hot()
        .runs
        .get(&task_run)
        .expect("the refused run")
        .clone();
    let RecoveryPlan::Continue(plan) = prepare_recovery_replay(
        &replay,
        &run_view,
        &McpCatalog::default(),
        &std::collections::HashMap::new(),
    )
    .expect("the refused plan call recovers") else {
        panic!("expected a continuation");
    };
    let resume = plan
        .resume
        .expect("the step resumes with the recorded answer");
    assert_eq!(resume.from, 1);
    assert_eq!(resume.calls.len(), 1);
    assert!(resume.recovered);
    assert_eq!(plan.history.len(), 1);
    assert_eq!(plan.history[0].content.as_deref(), Some(refusal));
    let thread = fixture
        .space
        .plane
        .store
        .reader()
        .thread(Some(fixture.group), task_root)
        .await
        .unwrap()
        .expect("the Task Thread");
    assert!(thread.work_plan.is_none());

    // A Subagent Run is refused defensively even if it reaches the recorder.
    let subagent_run = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:subagent-run",
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": subagent_run,
                        "chat": fixture.chat,
                        "bot": fixture.bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "subagent": Id::new(),
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    let before = fixture.event_count().await;
    let mut recorder =
        fixture.recorder(&model, fixture.chat, None, subagent_run, vec![call.clone()]);
    let output = neha_loop::Recorder::plan(&mut recorder, 1, &call, &plan_request)
        .await
        .unwrap();
    let refusal = "The plan was not changed: a Subagent does not set work progress.";
    assert_eq!(output.text, refusal);
    assert_eq!(fixture.event_count().await, before + 1);
    let (kind, _, _, data) = fixture.last_event().await;
    assert_eq!(kind, "neha.memory.answered");
    let data: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["run"], json!(subagent_run));
    assert_eq!(data["answer"], json!(refusal));
    let replay = neha_loop::Recorder::plan(&mut recorder, 1, &call, &plan_request)
        .await
        .unwrap();
    assert_eq!(replay.text, refusal);
    assert_eq!(fixture.event_count().await, before + 1);
    assert!(
        fixture.space.state.read().unwrap().chats[&fixture.chat]
            .work_plan
            .is_none()
    );
}

#[tokio::test]
async fn recorder_refuses_a_plan_write_on_a_claimed_task_without_an_assignee() {
    let fixture = WorkPlanSpace::open().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let call = LoopCall {
        call: "plan-call".to_owned(),
        tool: neha::tool::PLAN.to_owned(),
        arguments: json!({"entries": []}),
        ..LoopCall::default()
    };
    let entries = json!([{"title": "Read the logs", "state": "doing"}]);
    let plan_request = PlanCall {
        entries: serde_json::from_value(entries.clone()).unwrap(),
    };
    let root = fixture
        .message(fixture.group, fixture.owner.id, "claimed")
        .await;
    let run = fixture.active_run(fixture.group, root).await;
    fixture.reply_plan(run, entries.clone()).await;
    let task = Id::new();
    let other_bot = Id::new();
    let other_run = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:claimed-task",
            vec![
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "task": task,
                        "group": fixture.group,
                        "root_message": root,
                        "owner": fixture.owner.id,
                        "state": "ready",
                    }),
                ),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(other_bot),
                    json!({
                        "task": task,
                        "state": "claimed",
                        "run": other_run,
                        "bot": other_bot,
                        "by": other_bot,
                        "source": "bot",
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    let before = fixture.event_count().await;
    let mut recorder = fixture.recorder(&model, fixture.group, Some(root), run, vec![call.clone()]);
    let output = neha_loop::Recorder::plan(&mut recorder, 1, &call, &plan_request)
        .await
        .unwrap();
    assert_eq!(
        output.text,
        "The plan was not changed: this Task is assigned to another Bot."
    );
    assert_eq!(fixture.event_count().await, before + 1);
    let (kind, _, _, _) = fixture.last_event().await;
    assert_eq!(kind, "neha.memory.answered");
    let thread = fixture
        .space
        .plane
        .store
        .reader()
        .thread(Some(fixture.group), root)
        .await
        .unwrap()
        .expect("the claimed Task Thread");
    assert!(thread.work_plan.is_none());
}

#[tokio::test]
async fn current_progress_anchor_reads_the_surface_and_skips_subagents() {
    let fixture = WorkPlanSpace::open().await;

    // A 1:1 Chat reads its persisted work plan into the bounded anchor.
    let chat_root = fixture
        .message(fixture.chat, fixture.owner.id, "hello")
        .await;
    let chat_run = fixture
        .plan_run(
            fixture.chat,
            chat_root,
            None,
            json!([
                {"title": "Read the request", "state": "done", "note": "read"},
                {"title": "Write the answer", "state": "doing"},
            ]),
            false,
        )
        .await;
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(
        fixture.space.plane.store.as_ref(),
        &fixture.space.plane.state,
        chat_run,
    )
    .await
    .unwrap();
    drop(guard);
    let progress = neha_bot::run::load_current_progress(
        fixture.space.plane.store.backend(),
        &fixture.space.plane.state,
        &snapshot,
    )
    .await
    .expect("a Chat with a work plan gets the anchor");
    assert!(progress.starts_with("[Current progress]"), "{progress}");
    assert!(
        progress.contains("- [done] Read the request — read"),
        "{progress}"
    );
    assert!(
        progress.contains("- [doing] Write the answer"),
        "{progress}"
    );

    // A Subagent Run never receives the surface's progress.
    let mut subagent = snapshot.clone();
    subagent.runs.get_mut(&chat_run).unwrap().subagent = Some(Id::new());
    assert_eq!(
        neha_bot::run::load_current_progress(
            fixture.space.plane.store.backend(),
            &fixture.space.plane.state,
            &subagent,
        )
        .await,
        None,
        "a Subagent gets no current-progress anchor"
    );

    // Finish the Run, then clear the Chat: the same snapshot gets no anchor.
    fixture
        .space
        .record(
            Id::new(),
            "work-plan:finish-chat-run",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(fixture.bot),
                    json!({
                        "run": chat_run,
                        "status": "succeeded",
                        "reply": null,
                        "usage": null,
                    }),
                )
                .acting(fixture.owner.id),
            ],
            json!({}),
        )
        .await;
    execute(
        &fixture.space,
        &fixture.owner,
        Id::new(),
        CommandCall::WorkPlanClear {
            chat: fixture.chat,
            thread: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        neha_bot::run::load_current_progress(
            fixture.space.plane.store.backend(),
            &fixture.space.plane.state,
            &snapshot,
        )
        .await,
        None,
        "a cleared Chat gets no current-progress anchor"
    );

    // A Group Thread reads its Thread work plan instead of a Chat column.
    let group_root = fixture
        .message(fixture.group, fixture.owner.id, "start")
        .await;
    let group_run = fixture
        .plan_run(
            fixture.group,
            group_root,
            Some(group_root),
            json!([
                {"title": "Draft", "state": "doing", "note": "in progress"},
            ]),
            false,
        )
        .await;
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(
        fixture.space.plane.store.as_ref(),
        &fixture.space.plane.state,
        group_run,
    )
    .await
    .unwrap();
    drop(guard);
    let progress = neha_bot::run::load_current_progress(
        fixture.space.plane.store.backend(),
        &fixture.space.plane.state,
        &snapshot,
    )
    .await
    .expect("a Thread with a work plan gets the anchor");
    assert!(progress.starts_with("[Current progress]"), "{progress}");
    assert!(
        progress.contains("- [doing] Draft — in progress"),
        "{progress}"
    );

    // A Run anchored at the Group Thread root has no explicit thread_id; its
    // Group summary still derives from the Thread work plan.
    let shown = execute(
        &fixture.space,
        &fixture.member,
        Id::new(),
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await
    .unwrap();
    let active = shown.result["active_runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["run"] == json!(group_run))
        .expect("the active Group Run");
    assert_eq!(active["work_plan_summary"]["total"], json!(1));
    assert_eq!(active["work_plan_summary"]["done"], json!(0));
    assert_eq!(active["work_plan_summary"]["doing_count"], json!(1));
    assert_eq!(active["work_plan_summary"]["current_title"], json!("Draft"));
    assert_eq!(active["plan"], json!({"done": 0, "total": 1}));
}
