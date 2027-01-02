//! Who works a new Task, and a Bot's atomic Task plan, at the command layer.
//!
//! A Task nobody can run is refused on every path that writes one; a Bot's
//! plan lands as one write or not at all.

use super::super::*;
use super::test_support::*;
use crate::commands::{BoardRun, BoardWrite};
use neha_loop::tools::PlannedTask;
use neha_record::state::TaskView;

/// A plain Group and a standalone Board with no claimants, both open to a
/// working Bot and an idle one; a third Bot holds no Grant in either.
struct TaskSpace {
    space: TestSpace,
    owner: crate::identity::Account,
    /// The Bot whose Run writes Tasks.
    scout: Id,
    /// An idle Bot the owner may assign.
    helper: Id,
    /// A Bot the owner may use that holds no Grant in the Group or Board.
    outsider: Id,
    group: Id,
    board: Id,
}

impl TaskSpace {
    async fn open() -> Self {
        let space = TestSpace::open().await;
        let owner = crate::identity::Account {
            id: Id::new(),
            ..account(true)
        };
        let (scout, helper, outsider, group, board) =
            (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let primary = Id::new();
        let by = Author::User(owner.id);
        let mut drafts = vec![EventDraft::new(
            EventKind::UserJoined,
            by,
            json!({"display_name": "Ada", "is_admin": true}),
        )];
        for (bot, name) in [(scout, "Scout"), (helper, "Helper"), (outsider, "Outsider")] {
            let computer = Id::new();
            drafts.push(EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": computer, "owner": owner.id, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ));
            drafts.push(EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": bot, "owner": owner.id, "name": name, "computer": computer,
                       "chat": Id::new()}),
            ));
        }
        {
            let computer = Id::new();
            drafts.push(EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": computer, "owner": owner.id, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ));
            drafts.push(EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": primary, "owner": owner.id, "name": "Neha", "computer": computer,
                       "chat": Id::new()}),
            ));
        }
        drafts.push(EventDraft::new(
            EventKind::GroupCreated,
            by,
            json!({"group": group, "owner": owner.id, "name": "Launch"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::BoardCreated,
            by,
            json!({"board": board, "owner": owner.id, "name": "Roadmap", "standalone": true,
                   "claimants": [], "tags": []}),
        ));
        for bot in [scout, helper] {
            drafts.push(EventDraft::new(
                EventKind::GroupGrantSet,
                by,
                json!({"group": group, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
            ));
            drafts.push(EventDraft::new(
                EventKind::BoardGrantSet,
                by,
                json!({"board": board, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
            ));
        }
        space
            .record(Id::new(), "board-tasks:seed", drafts, json!({}))
            .await;
        space
            .state
            .write()
            .unwrap()
            .primary_bots
            .insert(owner.id, primary);
        Self {
            space,
            owner,
            scout,
            helper,
            outsider,
            group,
            board,
        }
    }

    /// Records one User root Message in `container`.
    async fn root(&self, container: Id, text: &str) -> Id {
        let message = Id::new();
        self.space
            .record(
                Id::new(),
                &format!("board-tasks:root:{message}"),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(self.owner.id),
                    json!({"message": message, "chat": container, "text": text}),
                )],
                json!({}),
            )
            .await;
        message
    }

    /// Starts one Run of the working Bot in `container`.
    async fn run_in(&self, container: Id) -> Id {
        let message = self.root(container, "Plan the launch").await;
        let run = Id::new();
        let data = json!({"run": run, "chat": container, "bot": self.scout, "command": run,
                          "message": message});
        let mut queued = data.clone();
        queued["settles_command"] = json!(false);
        queued["origin"] = json!("user");
        self.space
            .record(
                Id::new(),
                &format!("board-tasks:run:{run}"),
                vec![
                    EventDraft::new(EventKind::RunQueued, Author::Bot(self.scout), queued)
                        .acting(self.owner.id),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(self.scout), data)
                        .acting(self.owner.id),
                ],
                json!({}),
            )
            .await;
        run
    }

    async fn user(&self, call: CommandCall) -> Result<Value, crate::error::ApiError> {
        let session = crate::identity::Session {
            id: Id::new(),
            kind: "web".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
            channel_kind: None,
        };
        crate::commands::execute(
            &self.space.context(),
            &self.owner,
            &session,
            Id::new(),
            call,
        )
        .await
        .map(|outcome| outcome.result)
    }

    fn write(&self) -> BoardWrite<'_> {
        BoardWrite {
            store: self.space.plane.store.as_ref(),
            state: &self.space.plane.state,
            groups: self.space.plane.locks.groups(),
            runs: &self.space.plane.runs,
            plane: &self.space.plane,
        }
    }

    fn board_run(&self, run: Id) -> BoardRun {
        BoardRun {
            bot: self.scout,
            run,
            acting: self.owner.id,
        }
    }

    async fn bot_create(
        &self,
        run: Id,
        container: Id,
        assignee: Option<Id>,
    ) -> Result<(Value, Vec<Id>), crate::error::ApiError> {
        crate::commands::create_from_bot(
            self.write(),
            self.board_run(run),
            container,
            None,
            "Draft the copy".to_owned(),
            None,
            false,
            Vec::new(),
            Vec::new(),
            assignee,
        )
        .await
    }

    async fn plan(
        &self,
        run: Id,
        call: &str,
        tasks: Vec<PlannedTask>,
    ) -> Result<(Value, Vec<Id>), crate::error::ApiError> {
        let action = Id::from_deterministic(
            0,
            &[
                b"task-plan-test-action:",
                run.as_uuid().as_bytes(),
                call.as_bytes(),
            ],
        );
        crate::commands::plan_from_bot(
            self.write(),
            self.board_run(run),
            self.group,
            call,
            action,
            None,
            tasks,
        )
        .await
    }

    async fn plan_titled(
        &self,
        run: Id,
        call: &str,
        title: Option<&str>,
        tasks: Vec<PlannedTask>,
    ) -> Result<(Value, Vec<Id>), crate::error::ApiError> {
        let action = Id::from_deterministic(
            0,
            &[
                b"task-plan-test-action:",
                run.as_uuid().as_bytes(),
                call.as_bytes(),
            ],
        );
        crate::commands::plan_from_bot(
            self.write(),
            self.board_run(run),
            self.group,
            call,
            action,
            title.map(str::to_owned),
            tasks,
        )
        .await
    }

    async fn messages(&self, container: Id) -> Vec<Value> {
        self.user(CommandCall::ConversationRead {
            conversation: container,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        })
        .await
        .unwrap()["messages"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    async fn tasks(&self, container: Id) -> Vec<TaskView> {
        self.space
            .plane
            .store
            .reader()
            .tasks_for_groups(&[container], false)
            .await
            .unwrap()
    }

    async fn task(&self, task: &Value) -> TaskView {
        let id: Id = serde_json::from_value(task.clone()).unwrap();
        self.space
            .plane
            .store
            .reader()
            .task_by_id(id)
            .await
            .unwrap()
            .expect("the projection holds the Task")
    }

    async fn event_count(&self) -> usize {
        self.space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .len()
    }
}

fn planned(key: &str, needs: &[&str], assignee: Option<Id>) -> PlannedTask {
    PlannedTask {
        key: Some(key.to_owned()),
        title: None,
        text: format!("Do {key}"),
        state: None,
        tags: Vec::new(),
        needs: needs.iter().map(|need| (*need).to_owned()).collect(),
        assignee,
    }
}

fn invalid(error: &crate::error::ApiError) {
    assert_eq!(
        error.code(),
        ErrorCode::InvalidArgument,
        "{}",
        error.test_message()
    );
}

#[tokio::test]
async fn a_user_cannot_leave_a_plain_group_task_without_an_assignee() {
    let scope = TaskSpace::open().await;
    let root = scope.root(scope.group, "Write the brief").await;
    let promote = |assignee| CommandCall::TaskPromote {
        message: root,
        board: None,
        title: None,
        state: None,
        assignee,
        tags: Vec::new(),
        needs: Vec::new(),
    };
    invalid(&scope.user(promote(None)).await.unwrap_err());
    invalid(
        &scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                title: None,
                text: "Write the brief".to_owned(),
                state: None,
                start_run: None,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap_err(),
    );
    assert!(scope.tasks(scope.group).await.is_empty());

    scope.user(promote(Some(scope.helper))).await.unwrap();
    // A standalone Board keeps an unassigned Task for claimants added later.
    scope
        .user(CommandCall::TaskCreate {
            group: scope.board,
            title: None,
            text: "Pick me up".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn clearing_the_assignee_of_a_plain_group_task_is_refused() {
    let scope = TaskSpace::open().await;
    for container in [scope.group, scope.board] {
        let created = scope
            .user(CommandCall::TaskCreate {
                group: container,
                title: None,
                text: "Write the brief".to_owned(),
                state: None,
                start_run: None,
                assignee: Some(scope.helper),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let cleared = scope
            .user(CommandCall::TaskUpdate {
                task: serde_json::from_value(created["task"].clone()).unwrap(),
                title: None,
                clear_title: None,
                clear_assignee: Some(true),
                assignee: None,
                tags: None,
                needs: None,
            })
            .await;
        let task = scope.task(&created["task"]).await;
        if container == scope.group {
            invalid(&cleared.unwrap_err());
            assert_eq!(task.assignee, Some(scope.helper));
        } else {
            cleared.unwrap();
            assert_eq!(task.assignee, None, "a Board Task waits for its claimants");
        }
    }
}

#[tokio::test]
async fn a_bot_task_in_a_plain_group_names_an_assignee_its_refusal_lists() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let before = scope.event_count().await;

    let refused = scope.bot_create(run, scope.group, None).await.unwrap_err();
    invalid(&refused);
    let message = refused.test_message();
    for bot in [scope.scout, scope.helper] {
        assert!(message.contains(&bot.to_string()), "{message} names {bot}");
    }
    assert!(message.contains("Helper"), "{message}");
    assert!(
        !message.contains(&scope.outsider.to_string()),
        "{message} names only Bots that can post here"
    );
    invalid(
        &scope
            .bot_create(run, scope.group, Some(scope.outsider))
            .await
            .unwrap_err(),
    );
    assert_eq!(
        scope.event_count().await,
        before,
        "a refusal writes nothing"
    );

    // The Bot may name itself.
    let (created, _) = scope
        .bot_create(run, scope.group, Some(scope.scout))
        .await
        .unwrap();
    assert_eq!(
        scope.task(&created["task"]).await.assignee,
        Some(scope.scout)
    );
}

#[tokio::test]
async fn a_bot_cannot_leave_a_task_unassigned_on_a_board_without_claimants() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.board).await;
    let refused = scope.bot_create(run, scope.board, None).await.unwrap_err();
    invalid(&refused);
    assert!(
        refused.test_message().contains(&scope.helper.to_string()),
        "{}",
        refused.test_message()
    );
    assert!(scope.tasks(scope.board).await.is_empty());
}

#[tokio::test]
async fn a_plan_with_one_invalid_task_creates_none() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let before = scope.event_count().await;
    let refused = scope
        .plan(
            run,
            "call-1",
            vec![
                planned("draft", &[], Some(scope.helper)),
                planned("review", &["draft"], Some(scope.outsider)),
                planned("ship", &["review"], Some(scope.helper)),
            ],
        )
        .await
        .unwrap_err();
    invalid(&refused);
    let message = refused.test_message();
    assert!(
        message.contains("tasks[1]") && message.contains("assignee"),
        "the refusal names the Task and its field: {message}"
    );
    assert!(scope.tasks(scope.group).await.is_empty());
    assert_eq!(
        scope.event_count().await,
        before,
        "a refusal writes nothing"
    );
}

#[tokio::test]
async fn a_plan_links_a_forward_key_and_refuses_a_cycle() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let helper = Some(scope.helper);
    invalid(
        &scope
            .plan(
                run,
                "call-1",
                vec![
                    planned("draft", &["review"], helper),
                    planned("review", &["draft"], helper),
                ],
            )
            .await
            .unwrap_err(),
    );
    assert!(scope.tasks(scope.group).await.is_empty());

    // `review` needs `draft`, which the plan writes after it.
    let (planned_tasks, _) = scope
        .plan(
            run,
            "call-2",
            vec![
                planned("review", &["draft"], helper),
                planned("draft", &[], helper),
            ],
        )
        .await
        .unwrap();
    let review = scope.task(&planned_tasks["tasks"][0]["task"]).await;
    let draft = scope.task(&planned_tasks["tasks"][1]["task"]).await;
    assert_eq!(review.needs, vec![draft.task]);
    assert_eq!(review.state, neha::record::TaskState::Waiting);
    assert_ne!(draft.state, neha::record::TaskState::Waiting);
}

#[tokio::test]
async fn a_replayed_plan_answers_once_and_a_changed_plan_conflicts() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let plan = vec![
        planned("draft", &[], Some(scope.helper)),
        planned("review", &["draft"], Some(scope.helper)),
    ];
    let (first, _) = scope.plan(run, "call-1", plan.clone()).await.unwrap();
    let (again, _) = scope.plan(run, "call-1", plan.clone()).await.unwrap();
    assert_eq!(again, first, "the same call replays its first answer");
    assert_eq!(scope.tasks(scope.group).await.len(), 2);

    let mut changed = plan.clone();
    changed[1].text = "Review twice".to_owned();
    let conflict = scope.plan(run, "call-1", changed).await.unwrap_err();
    assert_eq!(
        conflict.code(),
        ErrorCode::IdempotencyConflict,
        "{}",
        conflict.test_message()
    );
    assert_eq!(scope.tasks(scope.group).await.len(), 2);

    // Another call of the same Run is another plan.
    scope.plan(run, "call-2", plan).await.unwrap();
    assert_eq!(scope.tasks(scope.group).await.len(), 4);
}

#[tokio::test]
async fn a_plan_schedules_its_ready_tasks_right_after_the_write() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let (planned_tasks, queued) = scope
        .plan(
            run,
            "call-1",
            vec![
                planned("build", &[], Some(scope.helper)),
                planned("ship", &["build"], Some(scope.helper)),
            ],
        )
        .await
        .unwrap();
    assert_eq!(queued, vec![scope.helper]);
    let build = scope.task(&planned_tasks["tasks"][0]["task"]).await;
    assert_eq!(build.state, neha::record::TaskState::Claimed);
    assert_eq!(build.claimed_by, Some(scope.helper));
    let ship = scope.task(&planned_tasks["tasks"][1]["task"]).await;
    assert_eq!(ship.state, neha::record::TaskState::Waiting);
}

#[tokio::test]
async fn a_board_with_claimants_and_a_legacy_attached_board_accept_unassigned_tasks() {
    let scope = TaskSpace::open().await;
    let by = Author::User(scope.owner.id);

    // Give the standalone Board a claimant: now a Bot may leave a Task unassigned.
    scope
        .user(CommandCall::BoardUpdate {
            board: scope.board,
            name: None,
            description: None,
            clear_description: false,
            claimants: Some(vec![scope.helper]),
            tags: None,
        })
        .await
        .unwrap();
    let board_run = scope.run_in(scope.board).await;
    let (created, _) = scope
        .bot_create(board_run, scope.board, None)
        .await
        .unwrap();
    assert_eq!(scope.task(&created["task"]).await.assignee, None);

    // A legacy attached Board (Group with `board_id`) keeps its historical behavior.
    let legacy_group = Id::new();
    let legacy_board = Id::new();
    scope
        .space
        .record(
            Id::new(),
            "board-tasks:legacy",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    by,
                    json!({"group": legacy_group, "owner": scope.owner.id, "name": "Legacy"}),
                ),
                EventDraft::new(
                    EventKind::BoardCreated,
                    by,
                    json!({"board": legacy_board, "owner": scope.owner.id, "name": "Attached",
                           "standalone": false, "claimants": [], "tags": []}),
                ),
                EventDraft::new(
                    EventKind::GroupBoardSet,
                    by,
                    json!({"group": legacy_group, "board": legacy_board}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    by,
                    json!({"group": legacy_group,
                           "principal": {"kind": "bot", "id": scope.scout},
                           "role": "post"}),
                ),
            ],
            json!({}),
        )
        .await;
    let legacy_root = scope.root(legacy_group, "Legacy work").await;
    let promoted = scope
        .user(CommandCall::TaskPromote {
            message: legacy_root,
            board: None,
            title: None,
            state: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(scope.task(&promoted["task"]).await.assignee, None);
}

#[tokio::test]
async fn a_plan_enforces_limits_keys_and_existing_needs_and_historical_tasks_replay() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let helper = Some(scope.helper);

    // Empty and over-limit plans are refused.
    invalid(&scope.plan(run, "empty", Vec::new()).await.unwrap_err());
    let too_many: Vec<PlannedTask> = (0..=neha_loop::tools::MAX_TASK_PLAN_TASKS)
        .map(|i| planned(&format!("t{i}"), &[], helper))
        .collect();
    invalid(&scope.plan(run, "too-many", too_many).await.unwrap_err());

    // Duplicate keys and self-dependencies are refused.
    invalid(
        &scope
            .plan(
                run,
                "dup-key",
                vec![planned("a", &[], helper), planned("a", &[], helper)],
            )
            .await
            .unwrap_err(),
    );
    invalid(
        &scope
            .plan(run, "self-need", vec![planned("a", &["a"], helper)])
            .await
            .unwrap_err(),
    );

    // Cross-container and canceled existing needs are refused, while a Completed
    // existing need makes the planned Task Ready immediately.
    let other_board_task = scope
        .user(CommandCall::TaskCreate {
            group: scope.board,
            title: None,
            text: "Elsewhere".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let other_id: Id = serde_json::from_value(other_board_task["task"].clone()).unwrap();
    invalid(
        &scope
            .plan(
                run,
                "cross",
                vec![planned("a", &[&other_id.to_string()], helper)],
            )
            .await
            .unwrap_err(),
    );

    let canceled_task = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            title: None,
            text: "Drop me".to_owned(),
            state: None,
            start_run: None,
            assignee: helper,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let canceled_id: Id = serde_json::from_value(canceled_task["task"].clone()).unwrap();
    scope
        .user(CommandCall::TaskCancel { task: canceled_id })
        .await
        .unwrap();
    invalid(
        &scope
            .plan(
                run,
                "canceled-need",
                vec![planned("a", &[&canceled_id.to_string()], helper)],
            )
            .await
            .unwrap_err(),
    );

    // Record a completed existing Task in the Group and a historical unassigned
    // Group Task directly in the record to prove replay stays compatible.
    let done_root = scope.root(scope.group, "Already finished").await;
    let done_task = Id::new();
    let historical_root = scope.root(scope.group, "Historical unassigned").await;
    let historical_task = Id::new();
    let by = Author::User(scope.owner.id);
    scope
        .space
        .record(
            Id::new(),
            "board-tasks:historical",
            vec![
                EventDraft::new(
                    EventKind::TaskCreated,
                    by,
                    json!({"task": done_task, "group": scope.group, "root_message": done_root,
                           "owner": scope.owner.id, "assignee": scope.helper, "tags": [],
                           "needs": [], "state": "ready"}),
                ),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    by,
                    json!({"task": done_task, "state": "claimed", "run": Id::new(),
                           "bot": scope.helper, "by": scope.owner.id}),
                ),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    by,
                    json!({"task": done_task, "state": "completed", "by": scope.owner.id}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    by,
                    json!({"task": historical_task, "group": scope.group,
                           "root_message": historical_root, "owner": scope.owner.id,
                           "assignee": null, "tags": [], "needs": [], "state": "ready"}),
                ),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        scope.task(&json!(historical_task)).await.assignee,
        None,
        "historical unassigned Group Tasks keep projecting without error"
    );

    let (planned_ready, _) = scope
        .plan(
            run,
            "completed-need",
            vec![planned("follow", &[&done_id_string(done_task)], helper)],
        )
        .await
        .unwrap();
    assert_eq!(planned_ready["tasks"][0]["state"], json!("ready"));
}

#[tokio::test]
async fn a_plan_trims_key_and_need_whitespace_and_replays_schedule_ready_tasks() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.board).await;
    let helper = Some(scope.helper);

    // Trimmed duplicate keys are rejected before any Task is created.
    let dup = scope
        .plan(
            run,
            "trimmed-dup",
            vec![
                planned(" step1 ", &[], helper),
                planned("step1", &[], helper),
            ],
        )
        .await
        .expect_err("whitespace-equivalent keys must collide");
    invalid(&dup);
    assert!(scope.tasks(scope.board).await.is_empty());

    // Keys and needs with surrounding whitespace match consistently, and the
    // normalized key is returned.
    let (created, queued) = scope
        .plan(
            run,
            "trimmed-ok",
            vec![
                planned(" step1 ", &[], helper),
                planned("step2", &["step1"], helper),
                planned("step3", &[" step2 "], helper),
            ],
        )
        .await
        .unwrap();
    assert_eq!(created["tasks"][0]["key"], json!("step1"));
    assert_eq!(queued, vec![scope.helper]);

    // If a Ready Task remained unclaimed (e.g. a crash or busy claimant after
    // append), replaying the same plan command re-runs schedule_container.
    let t1 = scope.task(&created["tasks"][0]["task"]).await;
    assert_eq!(t1.state, neha::record::TaskState::Claimed);
    let busy_run = t1.active_run.expect("first task claimed");
    // Cancel the first claim back to Ready and end its Run so helper is idle.
    scope
        .space
        .record(
            Id::new(),
            "board-tasks:release-for-replay",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(scope.helper),
                    json!({"run": busy_run, "status": "cancelled"}),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::User(scope.owner.id),
                    json!({
                        "task": t1.task,
                        "state": "ready",
                        "run": null,
                        "bot": null,
                        "by": scope.owner.id,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    assert_eq!(
        scope.task(&created["tasks"][0]["task"]).await.state,
        neha::record::TaskState::Ready
    );

    let (replayed, replayed_queued) = scope
        .plan(
            run,
            "trimmed-ok",
            vec![
                planned(" step1 ", &[], helper),
                planned("step2", &["step1"], helper),
                planned("step3", &[" step2 "], helper),
            ],
        )
        .await
        .unwrap();
    assert_eq!(replayed, created);
    assert_eq!(replayed_queued, vec![scope.helper]);
    assert_eq!(
        scope.task(&created["tasks"][0]["task"]).await.state,
        neha::record::TaskState::Claimed,
        "replaying a committed task_plan schedules its Ready Tasks"
    );
}

#[tokio::test]
async fn archiving_a_board_schedules_queued_bots_other_ready_boards() {
    let scope = TaskSpace::open().await;
    // Create a second standalone Board sharing the same claimant Bot.
    let board_b: Id = serde_json::from_value(
        scope
            .user(CommandCall::BoardCreate {
                name: "Board B".to_owned(),
                description: None,
                users: Vec::new(),
                bots: vec![scope.helper],
                claimants: vec![scope.helper],
                tags: Vec::new(),
                public: false,
            })
            .await
            .unwrap()["board"]
            .clone(),
    )
    .unwrap();
    // Fill all 3 default per-Bot Main lanes: scope.group (Running), a third
    // Board C (Running), and scope.board (Queued).
    let board_c: Id = serde_json::from_value(
        scope
            .user(CommandCall::BoardCreate {
                name: "Board C".to_owned(),
                description: None,
                users: Vec::new(),
                bots: vec![scope.helper],
                claimants: vec![scope.helper],
                tags: Vec::new(),
                public: false,
            })
            .await
            .unwrap()["board"]
            .clone(),
    )
    .unwrap();
    let msg_g = scope.root(scope.group, "busy g").await;
    let msg_c = scope.root(board_c, "busy c").await;
    let msg_a = scope.root(scope.board, "queued a").await;
    let run_g = Id::new();
    let run_c = Id::new();
    let run_a = Id::new();
    let by_bot = Author::Bot(scope.helper);
    scope
        .space
        .record(
            Id::new(),
            "board-tasks:fill-lanes-before-archive",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    by_bot,
                    json!({"run": run_g, "chat": scope.group, "bot": scope.helper,
                           "message": msg_g, "command": Id::new(), "settles_command": false}),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::RunStarted,
                    by_bot,
                    json!({"run": run_g, "chat": scope.group, "bot": scope.helper,
                           "message": msg_g, "command": Id::new()}),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::RunQueued,
                    by_bot,
                    json!({"run": run_c, "chat": board_c, "bot": scope.helper,
                           "message": msg_c, "command": Id::new(), "settles_command": false}),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::RunStarted,
                    by_bot,
                    json!({"run": run_c, "chat": board_c, "bot": scope.helper,
                           "message": msg_c, "command": Id::new()}),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::RunQueued,
                    by_bot,
                    json!({"run": run_a, "chat": scope.board, "bot": scope.helper,
                           "message": msg_a, "command": Id::new(), "settles_command": false}),
                )
                .acting(scope.owner.id),
            ],
            json!({}),
        )
        .await;

    // While all 3 lanes are occupied, Board B's Task stays Ready.
    let created_b = scope
        .user(CommandCall::TaskCreate {
            group: board_b,
            title: None,
            text: "waiting for freed slot".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    assert_eq!(
        scope.task(&created_b["task"]).await.state,
        neha::record::TaskState::Ready
    );

    // Archiving scope.board cancels its Queued Run (dropping lanes from 3 to 2)
    // and must immediately claim Board B's Ready Task for scope.helper.
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let outcome = crate::commands::execute(
        &scope.space.context(),
        &scope.owner,
        &session,
        Id::new(),
        CommandCall::BoardArchive {
            board: scope.board,
            archived: true,
        },
    )
    .await
    .unwrap();
    assert!(
        outcome.queued.contains(&scope.helper),
        "archiving a Board with a Queued Run must schedule the freed Bot: {:?}",
        outcome.queued
    );
    assert_eq!(
        scope.task(&created_b["task"]).await.state,
        neha::record::TaskState::Claimed,
        "Board B's Ready Task must be claimed once Board A's Queued Run is cancelled"
    );
}

#[tokio::test]
async fn draft_tasks_never_auto_claim_and_support_start_run_attach_set_state_and_group_archive() {
    let scope = TaskSpace::open().await;

    // 1. Parked Draft Task: never auto-claimed, preserves readable title.
    let parked = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            title: Some("Design unified Group/Board".to_owned()),
            text: "Explore the unified Group + on-demand Board model.".to_owned(),
            state: Some(neha::record::TaskState::Draft),
            start_run: None,
            assignee: Some(scope.helper),
            tags: vec!["design".to_owned()],
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let parked_view = scope.task(&parked["task"]).await;
    assert_eq!(parked_view.state, neha::record::TaskState::Draft);
    assert_eq!(
        parked_view.title.as_deref(),
        Some("Design unified Group/Board")
    );
    assert_eq!(parked_view.active_run, None);

    // 2. Active Draft Task with start_run=true: queues User-origin alignment Run
    //    on the Thread WITHOUT claiming the Task.
    let aligning = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            title: Some("Align API surface".to_owned()),
            text: "Let's align on the API surface before coding.".to_owned(),
            state: Some(neha::record::TaskState::Draft),
            start_run: Some(true),
            assignee: Some(scope.helper),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let aligning_view = scope.task(&aligning["task"]).await;
    assert_eq!(aligning_view.state, neha::record::TaskState::Draft);
    assert_eq!(aligning_view.active_run, None);
    {
        let state = scope.space.plane.state.read().unwrap();
        assert!(
            state.runs.values().any(|run| {
                run.chat == scope.group
                    && run.thread_id == Some(aligning_view.thread)
                    && run.bot == scope.helper
                    && run.origin == neha::record::RunOrigin::User
            }),
            "start_run=true on a Draft Task queues a User-origin alignment Run"
        );
    }

    // 3. TaskSetState Draft -> Ready releases the parked Task and claims it;
    //    TaskSetState Claimed -> Draft stops its claim and updates title.
    scope
        .user(CommandCall::TaskSetState {
            task: parked_view.task,
            state: neha::record::TaskState::Ready,
            title: Some("Implement unified Group/Board".to_owned()),
            reason: None,
        })
        .await
        .unwrap();
    let promoted = scope.task(&parked["task"]).await;
    assert_eq!(promoted.state, neha::record::TaskState::Claimed);
    assert_eq!(
        promoted.title.as_deref(),
        Some("Implement unified Group/Board")
    );
    scope
        .user(CommandCall::TaskSetState {
            task: parked_view.task,
            state: neha::record::TaskState::Draft,
            title: None,
            reason: None,
        })
        .await
        .unwrap();
    let stepped_back = scope.task(&parked["task"]).await;
    assert_eq!(stepped_back.state, neha::record::TaskState::Draft);
    assert_eq!(stepped_back.active_run, None);

    // 3b. User task_promote accepts `in_progress` in place without requiring an
    //     assignee or posting an "Assigned to the Bot." message.
    let promote_root = Id::new();
    scope
        .space
        .record(
            Id::new(),
            "seed-group-thread-for-in-progress-promote",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(scope.owner.id),
                json!({
                    "message": promote_root,
                    "chat": scope.group,
                    "text": "Investigate checkout latency",
                    "mentions": [],
                    "all_bots": false,
                }),
            )],
            json!({}),
        )
        .await;
    let promoted_ip = scope
        .user(CommandCall::TaskPromote {
            message: promote_root,
            board: None,
            title: Some("Checkout latency".to_owned()),
            state: Some(neha::record::TaskState::InProgress),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        })
        .await
        .expect("in-place task_promote as in_progress without assignee must succeed");
    assert_eq!(promoted_ip["state"], json!("in_progress"));
    let promoted_ip_view = scope.task(&promoted_ip["task"]).await;
    assert_eq!(promoted_ip_view.state, neha::record::TaskState::InProgress);
    assert_eq!(promoted_ip_view.assignee, None);
    assert_eq!(promoted_ip_view.active_run, None);

    // 3c. In-place assigned `in_progress` promotion does not post an
    //     "Assigned to the Bot." reply, and cross-Board promotion rejects `in_progress`.
    let assigned_promote_root = Id::new();
    scope
        .space
        .record(
            Id::new(),
            "seed-group-thread-for-assigned-in-progress-promote",
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(scope.owner.id),
                json!({
                    "message": assigned_promote_root,
                    "chat": scope.group,
                    "text": "Audit webhook retries",
                    "mentions": [],
                    "all_bots": false,
                }),
            )],
            json!({}),
        )
        .await;
    let cross_board_err = scope
        .user(CommandCall::TaskPromote {
            message: assigned_promote_root,
            board: Some(scope.board),
            title: Some("Audit retries".to_owned()),
            state: Some(neha::record::TaskState::InProgress),
            assignee: Some(scope.scout),
            tags: Vec::new(),
            needs: Vec::new(),
        })
        .await
        .expect_err("cross-Board task_promote must reject in_progress");
    assert_eq!(
        cross_board_err.code(),
        neha::error::ErrorCode::InvalidArgument
    );
    let assigned_ip = scope
        .user(CommandCall::TaskPromote {
            message: assigned_promote_root,
            board: None,
            title: Some("Audit retries".to_owned()),
            state: Some(neha::record::TaskState::InProgress),
            assignee: Some(scope.scout),
            tags: Vec::new(),
            needs: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(assigned_ip["state"], json!("in_progress"));
    let thread_summary = scope
        .space
        .plane
        .store
        .reader()
        .thread(Some(scope.group), assigned_promote_root)
        .await
        .unwrap()
        .expect("promoted thread exists");
    assert_eq!(
        thread_summary.reply_count, 0,
        "in-place in_progress promote must not post an Assigned to the Bot. reply"
    );

    // 4. Bot task_attach attaches an InProgress Task in place on the current Group
    //    Thread by default without copying into a new Thread, and is idempotent.
    let existing_root = Id::new();
    let run_id = Id::new();
    scope
        .space
        .record(
            Id::new(),
            "seed-group-thread-for-attach",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(scope.owner.id),
                    json!({
                        "message": existing_root,
                        "chat": scope.group,
                        "text": "Let's discuss caching",
                        "mentions": [scope.scout],
                        "all_bots": false,
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(scope.scout),
                    json!({
                        "run": run_id,
                        "chat": scope.group,
                        "bot": scope.scout,
                        "message": existing_root,
                        "command": Id::new(),
                    }),
                )
                .acting(scope.owner.id),
            ],
            json!({}),
        )
        .await;
    let (attached, queued) = crate::commands::attach_from_bot(
        scope.write(),
        scope.board_run(run_id),
        scope.group,
        Id::new(),
        None,
        None,
        false,
        Some("Caching strategy".to_owned()),
        None,
        vec!["perf".to_owned()],
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    assert!(
        queued.is_empty(),
        "default InProgress attach does not schedule"
    );
    assert_eq!(attached.get("will_claim_after_turn"), None);
    let attached_view = scope.task(&attached["task"]).await;
    assert_eq!(attached_view.root_message, existing_root);
    assert_eq!(attached_view.thread, existing_root);
    assert_eq!(attached_view.state, neha::record::TaskState::InProgress);
    assert_eq!(attached_view.title.as_deref(), Some("Caching strategy"));
    let (repeat, _) = crate::commands::attach_from_bot(
        scope.write(),
        scope.board_run(run_id),
        scope.group,
        Id::new(),
        None,
        None,
        false,
        Some("Duplicate".to_owned()),
        None,
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(repeat["task"], attached["task"]);
    assert_eq!(repeat["existing"], json!(true));

    // 4a-bis. Stepping back to Draft and moving Draft -> InProgress directly
    //         works in place without triggering a self-claim handoff.
    let (back_to_draft, _) = crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(run_id),
        scope.group,
        Id::new(),
        false,
        attached_view.task,
        Some(neha::record::TaskState::Draft),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(back_to_draft["state"], json!("draft"));
    let (direct_in_progress, direct_ip_queued) = crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(run_id),
        scope.group,
        Id::new(),
        false,
        attached_view.task,
        Some(neha::record::TaskState::InProgress),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert!(direct_ip_queued.is_empty());
    assert_eq!(direct_in_progress["state"], json!("in_progress"));
    assert_eq!(direct_in_progress.get("will_claim_after_turn"), None);
    crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(run_id),
        scope.group,
        Id::new(),
        false,
        attached_view.task,
        Some(neha::record::TaskState::Draft),
        None,
        None,
        None,
    )
    .await
    .unwrap();

    // 4b. Bot set_state_from_bot moves a Draft Task to Ready (signaling
    //     will_claim_after_turn while the current Run holds the Thread lane),
    //     and a claiming Run can step its own Claimed Task back to Draft.
    let (bot_ready, bot_ready_queued) = crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(run_id),
        scope.group,
        Id::new(),
        false,
        attached_view.task,
        Some(neha::record::TaskState::Ready),
        Some("Caching rollout".to_owned()),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(bot_ready["state"], json!("ready"));
    assert_eq!(bot_ready["title"], json!("Caching rollout"));
    assert_eq!(bot_ready["will_claim_after_turn"], json!(true));
    assert!(
        bot_ready["handoff_note"]
            .as_str()
            .is_some_and(|note| note.contains("end your turn")),
        "self-ready on the active Thread should tell the Bot to end its turn: {bot_ready}"
    );
    let claimed_attached = scope.task(&attached["task"]).await;
    assert!(matches!(
        claimed_attached.state,
        neha::record::TaskState::Ready | neha::record::TaskState::Claimed
    ));
    let _ = bot_ready_queued;

    // 4c. Direct attach_from_bot(state="ready") on an untracked Group Thread
    //     also signals will_claim_after_turn when the Bot owns the Thread lane.
    let direct_ready_root = Id::new();
    let direct_ready_run = Id::new();
    scope
        .space
        .record(
            Id::new(),
            "seed-group-thread-for-direct-ready-attach",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(scope.owner.id),
                    json!({
                        "message": direct_ready_root,
                        "chat": scope.group,
                        "text": "Ship the login fix",
                        "mentions": [scope.scout],
                        "all_bots": false,
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(scope.scout),
                    json!({
                        "run": direct_ready_run,
                        "chat": scope.group,
                        "bot": scope.scout,
                        "message": direct_ready_root,
                        "command": Id::new(),
                    }),
                )
                .acting(scope.owner.id),
            ],
            json!({}),
        )
        .await;
    let (direct_ready, _) = crate::commands::attach_from_bot(
        scope.write(),
        scope.board_run(direct_ready_run),
        scope.group,
        Id::new(),
        None,
        None,
        false,
        Some("Ship login fix".to_owned()),
        Some(neha::record::TaskState::Ready),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(direct_ready["state"], json!("ready"));
    assert_eq!(direct_ready["will_claim_after_turn"], json!(true));
    assert!(direct_ready["handoff_note"].as_str().is_some());

    // 4d. Negative handoff cases: moving a Task in a *different* Thread to Ready
    //     or attaching a Ready Task assigned to *another* Bot does not set
    //     will_claim_after_turn.
    let other_thread_draft = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            text: "Separate thread draft".to_owned(),
            title: Some("Separate draft".to_owned()),
            state: Some(neha::record::TaskState::Draft),
            start_run: None,
            assignee: Some(scope.scout),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let other_thread_task = scope.task(&other_thread_draft["task"]).await;
    let (cross_thread_ready, _) = crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(direct_ready_run),
        scope.group,
        Id::new(),
        false,
        other_thread_task.task,
        Some(neha::record::TaskState::Ready),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(cross_thread_ready["state"], json!("ready"));
    assert_eq!(cross_thread_ready.get("will_claim_after_turn"), None);

    let handoff_root = Id::new();
    let handoff_run = Id::new();
    scope
        .space
        .record(
            Id::new(),
            "seed-group-thread-for-other-bot-attach",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(scope.owner.id),
                    json!({
                        "message": handoff_root,
                        "chat": scope.group,
                        "text": "Pass to Quill",
                        "mentions": [scope.scout],
                        "all_bots": false,
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(scope.scout),
                    json!({
                        "run": handoff_run,
                        "chat": scope.group,
                        "bot": scope.scout,
                        "message": handoff_root,
                        "command": Id::new(),
                    }),
                )
                .acting(scope.owner.id),
            ],
            json!({}),
        )
        .await;
    let (other_bot_ready, other_bot_queued) = crate::commands::attach_from_bot(
        scope.write(),
        scope.board_run(handoff_run),
        scope.group,
        Id::new(),
        None,
        None,
        false,
        Some("Helper work".to_owned()),
        Some(neha::record::TaskState::Ready),
        Vec::new(),
        Vec::new(),
        Some(scope.helper),
    )
    .await
    .unwrap();
    assert_eq!(other_bot_ready["state"], json!("ready"));
    assert_eq!(other_bot_ready.get("will_claim_after_turn"), None);
    assert!(
        other_bot_queued.contains(&scope.helper),
        "assigning to idle Helper should queue Helper immediately: {other_bot_queued:?}"
    );
    if let Some(claiming_run) = claimed_attached.active_run {
        let (back_draft, _) = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(claiming_run),
            scope.group,
            Id::new(),
            false,
            attached_view.task,
            Some(neha::record::TaskState::Draft),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(back_draft["state"], json!("draft"));
        let back_view = scope.task(&attached["task"]).await;
        assert_eq!(back_view.state, neha::record::TaskState::Draft);
        assert_eq!(back_view.active_run, None);
    }

    // 5. GroupArchive makes the Group read-only and blocks new Tasks, Task
    //    mutations, Group updates/grants, landing targets, and solo-owner trust;
    //    restoring re-enables them.
    scope
        .user(CommandCall::GroupArchive {
            group: scope.group,
            archived: true,
        })
        .await
        .unwrap();
    {
        let state = scope.space.plane.state.read().unwrap();
        assert!(state.groups.get(&scope.group).unwrap().archived);
        assert!(!neha_record::state::is_solo_owner_container(
            &*state,
            scope.group,
            scope.owner.id
        ));
    }
    assert!(
        scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                title: None,
                text: "Blocked by archive".to_owned(),
                state: None,
                start_run: None,
                assignee: Some(scope.helper),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .is_err()
    );
    assert!(
        scope
            .user(CommandCall::TaskUpdate {
                task: parked_view.task,
                title: Some("Blocked rename".to_owned()),
                clear_title: None,
                assignee: None,
                clear_assignee: None,
                tags: None,
                needs: None,
            })
            .await
            .is_err(),
        "archived Group must block TaskUpdate"
    );
    assert!(
        scope
            .user(CommandCall::TaskSetState {
                task: parked_view.task,
                state: neha::record::TaskState::Ready,
                title: None,
                reason: None,
            })
            .await
            .is_err(),
        "archived Group must block TaskSetState"
    );
    assert!(
        scope
            .user(CommandCall::GroupUpdate(neha::surface::GroupUpdate {
                group: scope.group,
                name: Some("Blocked rename".to_owned()),
                description: None,
                clear_description: false,
            }))
            .await
            .is_err(),
        "archived Group must block GroupUpdate"
    );
    assert!(
        scope
            .user(CommandCall::GroupGrantSet {
                group: scope.group,
                principal: neha::record::GroupPrincipal::Everyone,
                role: neha::record::GroupRole::Read,
            })
            .await
            .is_err(),
        "archived Group must block GroupGrantSet"
    );
    {
        let state = scope.space.plane.state.read().unwrap();
        assert!(
            crate::commands::landing::validate_landing_target(
                &state,
                scope.owner.id,
                "group",
                scope.group,
            )
            .is_err(),
            "archived Group must not be accepted as an invitation landing target"
        );
    }
    scope
        .user(CommandCall::GroupArchive {
            group: scope.group,
            archived: false,
        })
        .await
        .unwrap();
    assert!(
        !scope
            .space
            .plane
            .state
            .read()
            .unwrap()
            .groups
            .get(&scope.group)
            .unwrap()
            .archived
    );
}

#[tokio::test]
async fn task_create_deduplicates_cloned_files_and_rejects_unassigned_start_run() {
    let scope = TaskSpace::open().await;

    // 1. start_run=true without an assignee must be rejected with InvalidArgument.
    let err = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            title: Some("No assignee".to_owned()),
            text: "Should fail".to_owned(),
            state: Some(neha::record::TaskState::Draft),
            start_run: Some(true),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .expect_err("start_run without assignee must fail");
    assert_eq!(err.code(), neha::error::ErrorCode::InvalidArgument);

    // 2. Forwarding two distinct source Files with identical (sha256, name, media_type)
    //    from another readable container into a target Group must deduplicate
    //    attached_file_ids instead of failing MessageAdded::validate()
    //    ("a Message lists a File once").
    let source_container = scope.board;
    let dup_a = Id::new();
    let dup_b = Id::new();
    let unique = Id::new();
    let sha_dup = "a".repeat(64);
    let sha_unique = "b".repeat(64);
    scope
        .space
        .record(
            Id::new(),
            "seed-duplicate-source-files",
            vec![
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(scope.owner.id),
                    json!({
                        "file": dup_a,
                        "chat": source_container,
                        "name": "spec.png",
                        "media_type": "image/png",
                        "size": 128,
                        "sha256": sha_dup,
                    }),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(scope.owner.id),
                    json!({
                        "file": dup_b,
                        "chat": source_container,
                        "name": "spec.png",
                        "media_type": "image/png",
                        "size": 128,
                        "sha256": sha_dup,
                    }),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(scope.owner.id),
                    json!({
                        "file": unique,
                        "chat": source_container,
                        "name": "notes.txt",
                        "media_type": "text/plain",
                        "size": 64,
                        "sha256": sha_unique,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    // Two identical files collapse to one File without triggering MessageAdded::validate.
    let created_single = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            title: Some("Duplicate pair".to_owned()),
            text: "Forwarding duplicate files".to_owned(),
            state: Some(neha::record::TaskState::Draft),
            start_run: None,
            assignee: Some(scope.helper),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: Some(vec![dup_a, dup_b]),
            source_chat: None,
        })
        .await
        .expect("identical forwarded files must deduplicate cleanly");
    let single_msg_id: Id = created_single["message"].as_str().unwrap().parse().unwrap();
    let single_msg = scope
        .space
        .plane
        .store
        .reader()
        .message_by_id(single_msg_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(single_msg.file_ids().len(), 1);

    // Identical pair plus a distinct file preserves order and attaches each unique File once.
    let created_multi = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            title: Some("Mixed files".to_owned()),
            text: "Forwarding duplicate and unique files".to_owned(),
            state: Some(neha::record::TaskState::Draft),
            start_run: None,
            assignee: Some(scope.helper),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: Some(vec![dup_a, unique, dup_b]),
            source_chat: None,
        })
        .await
        .expect("mixed forwarded files must deduplicate while preserving order");
    let multi_msg_id: Id = created_multi["message"].as_str().unwrap().parse().unwrap();
    let multi_msg = scope
        .space
        .plane
        .store
        .reader()
        .message_by_id(multi_msg_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(multi_msg.file_ids().len(), 2);
    assert_eq!(multi_msg.file_ids()[0], single_msg.file_ids()[0]);
}

#[tokio::test]
async fn task_reopen_rejects_unclaimable_task_until_claimant_or_assignee_is_available() {
    let scope = TaskSpace::open().await;

    // Ensure scope.helper is a claimant on the standalone Board so creating an
    // unassigned Ready Task claims it, then complete that claim cleanly.
    scope
        .user(CommandCall::BoardUpdate {
            board: scope.board,
            name: None,
            description: None,
            clear_description: false,
            claimants: Some(vec![scope.helper]),
            tags: None,
        })
        .await
        .unwrap();
    let created = scope
        .user(CommandCall::TaskCreate {
            group: scope.board,
            title: Some("Reopen check".to_owned()),
            text: "Board task".to_owned(),
            state: Some(neha::record::TaskState::Ready),
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let task_id: Id = created["task"].as_str().unwrap().parse().unwrap();
    let claimed = scope.task(&created["task"]).await;
    assert_eq!(claimed.state, neha::record::TaskState::Claimed);
    let active_run = claimed.active_run.expect("claimed Task has an active run");
    scope
        .space
        .record(
            Id::new(),
            "complete-board-task-for-reopen-test",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(scope.helper),
                    json!({
                        "run": active_run,
                        "status": "succeeded",
                        "subagents_pending": false,
                    }),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::User(scope.owner.id),
                    json!({
                        "task": task_id,
                        "state": "completed",
                        "by": scope.owner.id,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    // Remove all claimants from the Board so reopening would strand the unassigned Task.
    scope
        .user(CommandCall::BoardUpdate {
            board: scope.board,
            name: None,
            description: None,
            clear_description: false,
            claimants: Some(Vec::new()),
            tags: None,
        })
        .await
        .unwrap();

    let err = scope
        .user(CommandCall::TaskReopen { task: task_id })
        .await
        .expect_err("reopening an unassigned Task on a Board with no claimants must fail");
    assert_eq!(err.code(), neha::error::ErrorCode::InvalidArgument);
    assert_eq!(
        scope.task(&created["task"]).await.state,
        neha::record::TaskState::Completed
    );

    // Restoring a claimant makes reopen succeed and claim the Task again.
    scope
        .user(CommandCall::BoardUpdate {
            board: scope.board,
            name: None,
            description: None,
            clear_description: false,
            claimants: Some(vec![scope.helper]),
            tags: None,
        })
        .await
        .unwrap();
    scope
        .user(CommandCall::TaskReopen { task: task_id })
        .await
        .expect("reopening with a live claimant succeeds");
    assert_eq!(
        scope.task(&created["task"]).await.state,
        neha::record::TaskState::Claimed
    );
}

#[tokio::test]
async fn revoking_board_bot_stops_active_run_releases_bound_task_and_blocks_bot_writes() {
    let scope = TaskSpace::open().await;

    // Give Scout a claimed Task on the standalone Board.
    let created = scope
        .user(CommandCall::TaskCreate {
            group: scope.board,
            text: "Build release bundle".to_owned(),
            title: Some("Release bundle".to_owned()),
            state: Some(neha::record::TaskState::Ready),
            start_run: None,
            assignee: Some(scope.scout),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let task_id = created["task"].as_str().unwrap().parse::<Id>().unwrap();
    let claimed = scope.task(&created["task"]).await;
    assert_eq!(claimed.state, neha::record::TaskState::Claimed);
    let claimed_run = claimed.active_run.expect("Scout claimed the Board Task");

    // Revoking Scout's Board grant atomically releases the bound Task to Ready
    // and cancels Scout's active Run on that Board.
    scope
        .user(CommandCall::BoardGrantRevoke {
            board: scope.board,
            principal: neha::record::GroupPrincipal::Bot { id: scope.scout },
        })
        .await
        .unwrap();

    let released = scope.task(&created["task"]).await;
    assert_eq!(released.state, neha::record::TaskState::Ready);
    assert_eq!(released.active_run, None);
    assert_eq!(released.claimed_by, None);
    {
        let state = scope.space.plane.state.read().unwrap();
        assert!(
            state
                .runs
                .get(&claimed_run)
                .is_none_or(|run| !run.status.is_active()),
            "revoked Bot's active Run must be stopped"
        );
    }
    let cancelled_run = scope
        .space
        .plane
        .store
        .reader()
        .run_by_id(claimed_run)
        .await
        .unwrap()
        .expect("cancelled Run persisted in SQL");
    assert_eq!(
        cancelled_run.status,
        neha_record::state::RunStatus::Cancelled
    );

    // Lowering a User's Board grant to Read also stops active Runs acting for
    // that User and releases their bound Task to Ready.
    let member = crate::identity::Account {
        id: Id::new(),
        ..account(false)
    };
    scope
        .space
        .record(
            Id::new(),
            "seed-board-member-for-lower-to-read",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member.id),
                    json!({"display_name": "Linus", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(scope.owner.id),
                    json!({
                        "bot": scope.helper,
                        "access": {"kind": "everyone"},
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(scope.owner.id),
                    json!({
                        "board": scope.board,
                        "principal": {"kind": "user", "id": member.id},
                        "role": "post",
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let member_session = crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    };
    let helper_task = crate::commands::execute(
        &scope.space.context(),
        &member,
        &member_session,
        Id::new(),
        CommandCall::TaskCreate {
            group: scope.board,
            text: "Audit checklist".to_owned(),
            title: Some("Audit checklist".to_owned()),
            state: Some(neha::record::TaskState::Ready),
            start_run: None,
            assignee: Some(scope.helper),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await
    .unwrap()
    .result;
    let helper_claimed = scope.task(&helper_task["task"]).await;
    assert_eq!(helper_claimed.state, neha::record::TaskState::Claimed);
    let helper_run = helper_claimed
        .active_run
        .expect("Helper claimed member's Board Task");

    scope
        .user(CommandCall::BoardGrantSet {
            board: scope.board,
            principal: neha::record::GroupPrincipal::User { id: member.id },
            role: neha::record::GroupRole::Read,
        })
        .await
        .unwrap();
    let helper_released = scope.task(&helper_task["task"]).await;
    assert_eq!(helper_released.state, neha::record::TaskState::Ready);
    assert_eq!(helper_released.active_run, None);
    {
        let state = scope.space.plane.state.read().unwrap();
        assert!(
            state
                .runs
                .get(&helper_run)
                .is_none_or(|run| !run.status.is_active()),
            "lowered-to-Read User's active Run must be stopped"
        );
    }
    let cancelled_helper = scope
        .space
        .plane
        .store
        .reader()
        .run_by_id(helper_run)
        .await
        .unwrap()
        .expect("cancelled Helper Run persisted in SQL");
    assert_eq!(
        cancelled_helper.status,
        neha_record::state::RunStatus::Cancelled
    );

    // Even when Scout holds an active Run elsewhere (e.g. in `scope.group`),
    // `create_from_bot`, `attach_from_bot`, and `set_state_from_bot` targeting
    // `scope.board` refuse Scout because Scout lost `Post` on `scope.board`,
    // while cross-Board `list_from_bot` (used by Primary Bot management
    // inspection on behalf of `owner`) still succeeds.
    let active_group_run = scope.run_in(scope.group).await;

    let create_err = crate::commands::create_from_bot(
        scope.write(),
        scope.board_run(active_group_run),
        scope.board,
        Some("Blocked".to_owned()),
        "Should fail".to_owned(),
        Some(neha::record::TaskState::Draft),
        false,
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("revoked Bot must not create Tasks");
    assert_eq!(create_err.code(), neha::error::ErrorCode::Forbidden);

    let attach_err = crate::commands::attach_from_bot(
        scope.write(),
        scope.board_run(active_group_run),
        scope.board,
        Id::new(),
        None,
        None,
        false,
        Some("Blocked attach".to_owned()),
        Some(neha::record::TaskState::Draft),
        Vec::new(),
        Vec::new(),
        None,
    )
    .await
    .expect_err("revoked Bot must not attach Tasks");
    assert_eq!(attach_err.code(), neha::error::ErrorCode::Forbidden);

    let set_state_err = crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(active_group_run),
        scope.board,
        Id::new(),
        false,
        task_id,
        Some(neha::record::TaskState::Draft),
        None,
        None,
        None,
    )
    .await
    .expect_err("revoked Bot must not change Task state");
    assert_eq!(set_state_err.code(), neha::error::ErrorCode::Forbidden);

    // Cross-Board Primary Bot inspection via `list_from_bot` still works for
    // `owner` without requiring the calling Bot to hold a grant on `board`.
    let listed = crate::commands::list_from_bot(
        scope.space.plane.store.as_ref(),
        &scope.space.plane.state,
        scope.board,
        scope.owner.id,
        scope.scout,
        None,
        false,
        &[],
        None,
        20,
    )
    .await
    .expect("cross-Board list_from_bot for owner still succeeds");
    assert!(
        listed["tasks"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["task"] == json!(task_id)))
    );
}

#[tokio::test]
async fn bot_set_state_in_two_bot_plain_group_self_assigns_or_delegates() {
    let scope = TaskSpace::open().await;

    // 1. Unassigned Draft Task in a 2-Bot plain Group: Scout moves it to Ready
    //    with `assignee: None` -> self-assigns to Scout and signals handoff.
    let self_draft = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            text: "Draft API spec".to_owned(),
            title: Some("API spec".to_owned()),
            state: Some(neha::record::TaskState::Draft),
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let self_task = scope.task(&self_draft["task"]).await;
    assert_eq!(self_task.assignee, None);

    let self_run = Id::new();
    scope
        .space
        .record(
            Id::new(),
            "seed-scout-thread-run-self",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(scope.scout),
                    json!({
                        "run": self_run,
                        "chat": scope.group,
                        "bot": scope.scout,
                        "message": self_task.root_message,
                        "command": Id::new(),
                    }),
                )
                .acting(scope.owner.id),
            ],
            json!({}),
        )
        .await;

    let (self_ready, _) = crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(self_run),
        scope.group,
        Id::new(),
        false,
        self_task.task,
        Some(neha::record::TaskState::Ready),
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(self_ready["state"], json!("ready"));
    assert_eq!(self_ready["assignee"], json!(scope.scout));
    assert_eq!(self_ready["will_claim_after_turn"], json!(true));
    assert!(self_ready["handoff_note"].as_str().is_some());
    let updated_self = scope.task(&self_draft["task"]).await;
    assert_eq!(updated_self.assignee, Some(scope.scout));

    // 2. Second unassigned Draft Task: Scout delegates it to Helper via
    //    explicit `assignee: Some(scope.helper)`.
    let delegate_draft = scope
        .user(CommandCall::TaskCreate {
            group: scope.group,
            text: "Write docs".to_owned(),
            title: Some("Write docs".to_owned()),
            state: Some(neha::record::TaskState::Draft),
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        })
        .await
        .unwrap();
    let delegate_task = scope.task(&delegate_draft["task"]).await;

    let (delegated, queued) = crate::commands::set_state_from_bot(
        scope.write(),
        scope.board_run(self_run),
        scope.group,
        Id::new(),
        false,
        delegate_task.task,
        Some(neha::record::TaskState::Ready),
        Some("Docs pass".to_owned()),
        Some(scope.helper),
        None,
    )
    .await
    .unwrap();
    assert_eq!(delegated["state"], json!("ready"));
    assert_eq!(delegated["title"], json!("Docs pass"));
    assert_eq!(delegated["assignee"], json!(scope.helper));
    assert_eq!(delegated.get("will_claim_after_turn"), None);
    assert!(
        queued.contains(&scope.helper),
        "delegating to idle Helper must schedule Helper: {queued:?}"
    );
    let updated_delegate = scope.task(&delegate_draft["task"]).await;
    assert_eq!(updated_delegate.assignee, Some(scope.helper));
    assert_eq!(updated_delegate.state, neha::record::TaskState::Claimed);
    assert_eq!(updated_delegate.claimed_by, Some(scope.helper));
}

#[tokio::test]
async fn vault_listing_and_attention_include_thread_for_board_and_omit_for_chat() {
    let scope = TaskSpace::open().await;
    let board_root = scope.root(scope.board, "Deploy credentials").await;
    let board_run = Id::new();
    let board_req = Id::new();
    let chat_id = {
        let state = scope.space.plane.state.read().unwrap();
        state.bots.get(&scope.scout).unwrap().chat
    };
    let chat_msg = Id::new();
    let chat_run = Id::new();
    let chat_req = Id::new();

    scope
        .space
        .record(
            Id::new(),
            "seed-vault-requests-board-and-chat",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(scope.scout),
                    json!({
                        "run": board_run,
                        "chat": scope.board,
                        "bot": scope.scout,
                        "message": board_root,
                        "command": Id::new(),
                        "origin": "board_task",
                    }),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(scope.scout),
                    json!({
                        "run": board_run,
                        "chat": scope.board,
                        "bot": scope.scout,
                        "message": board_root,
                        "command": Id::new(),
                    }),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(scope.scout),
                    json!({
                        "request": board_req,
                        "run": board_run,
                        "chat": scope.board,
                        "bot": scope.scout,
                        "acting": scope.owner.id,
                        "step": 1,
                        "index": 0,
                        "call": "c1",
                        "kind": "secret",
                        "name": "board-token",
                        "label": "Board token",
                        "purpose": "Deploy Board task",
                    }),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(scope.owner.id),
                    json!({"chat": chat_id, "owner": scope.owner.id, "bot": scope.scout}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(scope.owner.id),
                    json!({"message": chat_msg, "chat": chat_id, "text": "Hi"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(scope.scout),
                    json!({
                        "run": chat_run,
                        "chat": chat_id,
                        "bot": scope.scout,
                        "message": chat_msg,
                        "command": Id::new(),
                    }),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(scope.scout),
                    json!({
                        "run": chat_run,
                        "chat": chat_id,
                        "bot": scope.scout,
                        "message": chat_msg,
                        "command": Id::new(),
                    }),
                )
                .acting(scope.owner.id),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(scope.scout),
                    json!({
                        "request": chat_req,
                        "run": chat_run,
                        "chat": chat_id,
                        "bot": scope.scout,
                        "acting": scope.owner.id,
                        "step": 1,
                        "index": 0,
                        "call": "c2",
                        "kind": "secret",
                        "name": "chat-token",
                        "label": "Chat token",
                        "purpose": "Call API",
                    }),
                )
                .acting(scope.owner.id),
            ],
            json!({}),
        )
        .await;

    let vault_board = scope
        .user(CommandCall::VaultList {
            chat: Some(scope.board),
        })
        .await
        .unwrap();
    let board_reqs = vault_board["requests"].as_array().unwrap();
    assert_eq!(board_reqs.len(), 1);
    assert_eq!(board_reqs[0]["request"], json!(board_req));
    assert_eq!(board_reqs[0]["thread"], json!(board_root));

    let vault_chat = scope
        .user(CommandCall::VaultList {
            chat: Some(chat_id),
        })
        .await
        .unwrap();
    let chat_reqs = vault_chat["requests"].as_array().unwrap();
    assert_eq!(chat_reqs.len(), 1);
    assert_eq!(chat_reqs[0]["request"], json!(chat_req));
    assert_eq!(chat_reqs[0].get("thread"), None);

    let attention = scope.user(CommandCall::AttentionList {}).await.unwrap();
    let items = attention["items"].as_array().unwrap();
    let board_item = items
        .iter()
        .find(|item| item["id"] == json!(board_req))
        .expect("Board credential in attention_list");
    assert_eq!(board_item["request"]["thread"], json!(board_root));
    let chat_item = items
        .iter()
        .find(|item| item["id"] == json!(chat_req))
        .expect("Chat credential in attention_list");
    assert_eq!(chat_item["request"].get("thread"), None);
}

fn done_id_string(id: Id) -> String {
    id.to_string()
}

/// T5/T6/T7/T8: explicit completion, the Bot gate, unbound blocked reply, and
/// task_list vs task_show history payloads.
mod honest_lifecycle {
    use super::*;
    use neha_record_sql::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    async fn create_ready(scope: &TaskSpace, needs: Vec<Id>) -> (Id, Id) {
        create_ready_in(scope, scope.group, needs).await
    }

    async fn create_ready_in(scope: &TaskSpace, group: Id, needs: Vec<Id>) -> (Id, Id) {
        let created = scope
            .user(CommandCall::TaskCreate {
                group,
                title: None,
                text: "Ship the release".to_owned(),
                state: None,
                start_run: None,
                assignee: Some(scope.scout),
                tags: Vec::new(),
                needs,
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let task: Id = serde_json::from_value(created["task"].clone()).unwrap();
        let root: Id = serde_json::from_value(created["message"].clone()).unwrap();
        (task, root)
    }

    /// The active Run bound to `task`, or a fresh live Run in the Group.
    async fn bot_run_for(scope: &TaskSpace, task: Id) -> Id {
        if let Some(run) = task_view(scope, task).await.active_run {
            return run;
        }
        scope.run_in(scope.group).await
    }

    async fn task_view(scope: &TaskSpace, task: Id) -> TaskView {
        scope
            .space
            .plane
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the Task exists")
    }

    #[tokio::test]
    async fn bot_task_complete_refuses_while_background_process_runs_and_completes_after() {
        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        let run = bot_run_for(&scope, task).await;
        let computer = {
            let state = scope.space.plane.state.read().unwrap();
            state.bots[&scope.scout].computer
        };
        let owner_key =
            neha_bot::process_events::owner_key(scope.group, Some(root), scope.owner.id);
        let row = |notify_on_exit: bool, status: BackgroundProcessStatus| BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-complete".to_owned(),
            bot_id: scope.scout,
            chat_id: scope.group,
            thread_id: Some(root),
            origin_message_id: root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: scope.owner.id,
            owner_key: owner_key.clone(),
            label: "codex · release".to_owned(),
            command_summary: "codex exec 'release'".to_owned(),
            cwd: "/tmp/workspace".to_owned(),
            pty: false,
            notify_on_exit,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        };
        scope
            .space
            .plane
            .store
            .processes()
            .insert_background_process(row(true, BackgroundProcessStatus::Running))
            .await
            .unwrap();
        let before = task_view(&scope, task).await;
        let refused = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            task,
            Some("done".to_owned()),
        )
        .await
        .expect_err("a running notify_on_exit process must refuse task_complete");
        assert!(
            refused.test_message().contains("cannot complete Task")
                && refused.test_message().contains("background process"),
            "{}",
            refused.test_message()
        );
        assert_eq!(task_view(&scope, task).await.state, before.state);

        scope
            .space
            .plane
            .store
            .processes()
            .mark_background_process_exited(computer, "bg-complete".to_owned(), Some(0), 2_000)
            .await
            .unwrap();
        let (result, _queued) = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            task,
            Some("delivered".to_owned()),
        )
        .await
        .expect("completion succeeds once no child work remains");
        assert_eq!(result["state"], json!("completed"));
        let done = task_view(&scope, task).await;
        assert_eq!(done.state, neha::record::TaskState::Completed);
        assert_eq!(done.state_reason.as_deref(), Some("delivered"));
        let last = done.state_history.as_ref().unwrap().last().unwrap();
        assert_eq!(last.source, neha::record::TaskTransitionSource::Bot);
        assert_eq!(last.reason.as_deref(), Some("delivered"));
    }

    #[tokio::test]
    async fn explicit_completion_unlocks_dependents_and_human_complete_records_user_source() {
        let scope = TaskSpace::open().await;
        let (upstream, _) = create_ready(&scope, Vec::new()).await;
        let (downstream, _) = create_ready(&scope, vec![upstream]).await;
        assert_eq!(
            task_view(&scope, downstream).await.state,
            neha::record::TaskState::Waiting
        );
        let run = bot_run_for(&scope, upstream).await;
        crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            upstream,
            Some("upstream delivered".to_owned()),
        )
        .await
        .unwrap();
        assert_eq!(
            task_view(&scope, upstream).await.state,
            neha::record::TaskState::Completed
        );
        let unlocked = task_view(&scope, downstream).await;
        assert!(
            matches!(
                unlocked.state,
                neha::record::TaskState::Ready | neha::record::TaskState::Claimed
            ),
            "completing upstream unlocks its dependent: {:?}",
            unlocked.state
        );

        let (manual, _) = create_ready(&scope, Vec::new()).await;
        let result = scope
            .user(CommandCall::TaskComplete {
                task: manual,
                summary: Some("checked by owner".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(result["state"], json!("completed"));
        let done = task_view(&scope, manual).await;
        assert_eq!(done.state, neha::record::TaskState::Completed);
        let last = done.state_history.as_ref().unwrap().last().unwrap();
        assert_eq!(last.source, neha::record::TaskTransitionSource::User);
        assert_eq!(last.reason.as_deref(), Some("checked by owner"));
    }

    #[tokio::test]
    async fn user_task_complete_refuses_a_paused_task_until_it_is_continued() {
        let scope = TaskSpace::open().await;
        let root = scope.root(scope.group, "Paused work").await;
        let task = Id::new();
        let run = Id::new();
        let by = Author::User(scope.owner.id);
        scope
            .space
            .record(
                Id::new(),
                "board-tasks:paused",
                vec![
                    EventDraft::new(
                        EventKind::TaskCreated,
                        by,
                        json!({"task": task, "group": scope.group, "root_message": root,
                               "owner": scope.owner.id, "assignee": scope.scout, "tags": [],
                               "needs": [], "state": "ready"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        by,
                        json!({"task": task, "state": "claimed", "run": run,
                               "bot": scope.scout, "by": scope.owner.id}),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        by,
                        json!({"task": task, "state": "paused", "by": scope.owner.id,
                               "reason": "the Task's remaining work was stopped"}),
                    )
                    .at_version(3),
                ],
                json!({}),
            )
            .await;
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Paused
        );

        let refused = scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .expect_err("a paused Task must be continued before it can be completed");
        invalid(&refused);
        assert!(
            refused
                .test_message()
                .contains("a paused Task must be continued before it can be completed"),
            "{}",
            refused.test_message()
        );
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Paused,
            "the refusal must leave the Task paused"
        );
    }

    #[tokio::test]
    async fn bot_task_complete_refuses_a_paused_task_until_it_is_continued() {
        let scope = TaskSpace::open().await;
        let root = scope.root(scope.group, "Paused work").await;
        let task = Id::new();
        let run = scope.run_in(scope.group).await;
        let by = Author::User(scope.owner.id);
        scope
            .space
            .record(
                Id::new(),
                "board-tasks:paused-bot",
                vec![
                    EventDraft::new(
                        EventKind::TaskCreated,
                        by,
                        json!({"task": task, "group": scope.group, "root_message": root,
                               "owner": scope.owner.id, "assignee": scope.scout, "tags": [],
                               "needs": [], "state": "ready"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        by,
                        json!({"task": task, "state": "claimed", "run": run,
                               "bot": scope.scout, "by": scope.owner.id}),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        by,
                        json!({"task": task, "state": "paused", "by": scope.owner.id,
                               "reason": "the Task's remaining work was stopped"}),
                    )
                    .at_version(3),
                ],
                json!({}),
            )
            .await;
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Paused
        );

        let refused = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            task,
            Some("done".to_owned()),
        )
        .await
        .expect_err("a paused Task must be continued before a Bot can complete it");
        invalid(&refused);
        assert!(
            refused
                .test_message()
                .contains("a paused Task must be continued before it can be completed"),
            "{}",
            refused.test_message()
        );
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Paused,
            "the refusal must leave the Task paused"
        );
    }

    #[tokio::test]
    async fn paused_task_with_unfinished_needs_resumes_to_waiting() {
        let scope = TaskSpace::open().await;
        let (prerequisite, _) = create_ready(&scope, Vec::new()).await;
        let (task, _) = create_ready(&scope, Vec::new()).await;
        scope
            .space
            .record(
                Id::new(),
                "board-tasks:paused-with-needs",
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::User(scope.owner.id),
                        json!({
                            "task": task,
                            "state": "paused",
                            "by": scope.owner.id,
                            "reason": "stopped",
                        }),
                    )
                    .at_version(3),
                ],
                json!({}),
            )
            .await;
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Paused
        );
        // Adding an unfinished prerequisite while the Task is paused leaves
        // the paused Task with a need that is not complete.
        scope
            .user(CommandCall::TaskUpdate {
                task,
                title: None,
                clear_title: None,
                clear_assignee: None,
                assignee: None,
                tags: None,
                needs: Some(vec![prerequisite]),
            })
            .await
            .unwrap();
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Paused
        );

        let resumed = scope
            .user(CommandCall::TaskSetState {
                task,
                state: neha::record::TaskState::Ready,
                title: None,
                reason: None,
            })
            .await
            .expect("a paused Task can return to waiting for its unfinished needs");
        assert_eq!(resumed["state"], json!("waiting"));
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Waiting,
            "unfinished prerequisites keep the resumed Task waiting"
        );
    }

    #[tokio::test]
    async fn unbound_blocked_survives_unrelated_settle_and_user_reply_auto_unblocks() {
        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        let blocked = scope
            .user(CommandCall::TaskSetState {
                task,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("待拍板 D1–D2".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(blocked["state"], json!("blocked"));
        let view = task_view(&scope, task).await;
        assert_eq!(view.state, neha::record::TaskState::Blocked);
        assert_eq!(view.active_run, None);
        assert_eq!(view.state_reason.as_deref(), Some("待拍板 D1–D2"));
        // A restart/background settle pass must leave an unbound blocked Task
        // untouched (is_bound_task checks active_run).
        assert!(
            !crate::board::settle_thread_tasks(&scope.space.plane.store, scope.group, root)
                .await
                .unwrap()
        );
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Blocked
        );
        // A User reply in the Task's Thread atomically lifts it to in_progress.
        scope
            .user(CommandCall::MessageSend(neha::surface::MessageSend {
                chat: scope.group,
                text: "D1–D2 已拍板，继续".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: Some(root),
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }))
            .await
            .unwrap();
        let resumed = task_view(&scope, task).await;
        assert_eq!(resumed.state, neha::record::TaskState::InProgress);
        let last = resumed.state_history.as_ref().unwrap().last().unwrap();
        assert_eq!(last.source, neha::record::TaskTransitionSource::User);
        assert_eq!(last.from, Some(neha::record::TaskState::Blocked));
        assert_eq!(last.to, neha::record::TaskState::InProgress);

        // A standalone Board Task follows the same reply auto-unblock.
        let (board_task, board_root) = create_ready_in(&scope, scope.board, Vec::new()).await;
        scope
            .user(CommandCall::TaskSetState {
                task: board_task,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("waiting on owner".to_owned()),
            })
            .await
            .unwrap();
        scope
            .user(CommandCall::MessageSend(neha::surface::MessageSend {
                chat: scope.board,
                text: "resume the board task".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: Some(board_root),
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }))
            .await
            .unwrap();
        let board_resumed = task_view(&scope, board_task).await;
        assert_eq!(board_resumed.state, neha::record::TaskState::InProgress);
        let last = board_resumed
            .state_history
            .as_ref()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(last.source, neha::record::TaskTransitionSource::User);
        assert_eq!(last.from, Some(neha::record::TaskState::Blocked));
        assert_eq!(last.to, neha::record::TaskState::InProgress);
    }

    #[tokio::test]
    async fn task_list_omits_history_while_task_show_returns_it() {
        let scope = TaskSpace::open().await;
        let (task, _) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        let listed = scope
            .user(CommandCall::TaskList {
                group: Some(scope.group),
                board: None,
                after_task: None,
                limit: None,

                archived: None,
            })
            .await
            .unwrap();
        let rows = listed.as_array().unwrap();
        let row = rows
            .iter()
            .find(|row| row["task"] == json!(task))
            .expect("the listed Task");
        assert!(row.get("state_history").is_none(), "task_list stays flat");
        assert_eq!(row["state_reason"], json!("done"));
        let shown = scope.user(CommandCall::TaskShow { task }).await.unwrap();
        let history = shown["state_history"].as_array().unwrap();
        assert!(!history.is_empty());
        assert_eq!(history.last().unwrap()["source"], json!("user"));
        assert_eq!(history.last().unwrap()["to"], json!("completed"));
    }

    #[tokio::test]
    async fn archive_round_trip_syncs_thread_task_and_filters_lists() {
        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        let archived = scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap();
        assert_eq!(archived["archived"], json!(true));
        let view = task_view(&scope, task).await;
        assert_eq!(view.state, neha::record::TaskState::Completed);
        assert!(view.archived_at.is_some());
        let thread = scope
            .space
            .plane
            .store
            .reader()
            .thread(Some(scope.group), root)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(thread.archived_at, view.archived_at);

        let default_rows = scope
            .user(CommandCall::TaskList {
                group: Some(scope.group),
                board: None,
                after_task: None,
                limit: None,
                archived: None,
            })
            .await
            .unwrap();
        assert!(
            default_rows
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["task"] != json!(task))
        );
        let only_rows = scope
            .user(CommandCall::TaskList {
                group: Some(scope.group),
                board: None,
                after_task: None,
                limit: None,
                archived: Some(neha::surface::ArchiveFilter::Only),
            })
            .await
            .unwrap();
        assert_eq!(only_rows.as_array().unwrap().len(), 1);
        assert_eq!(only_rows[0]["task"], json!(task));
        assert!(only_rows[0]["archived_at"].is_string());
        let include_rows = scope
            .user(CommandCall::TaskList {
                group: Some(scope.group),
                board: None,
                after_task: None,
                limit: None,
                archived: Some(neha::surface::ArchiveFilter::Include),
            })
            .await
            .unwrap();
        assert!(
            include_rows
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["task"] == json!(task))
        );

        let default_threads = scope
            .user(CommandCall::GroupThreadsList {
                group: scope.group,
                archived: None,
                limit: None,
                before_seq: None,
                before_thread: None,
                threads: None,
            })
            .await
            .unwrap();
        assert!(
            default_threads
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["thread"]["id"] != json!(root))
        );
        let only_threads = scope
            .user(CommandCall::GroupThreadsList {
                group: scope.group,
                archived: Some(neha::surface::ArchiveFilter::Only),
                limit: None,
                before_seq: None,
                before_thread: None,
                threads: None,
            })
            .await
            .unwrap();
        assert!(
            only_threads
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["thread"]["id"] == json!(root))
        );

        let shown = scope.user(CommandCall::TaskShow { task }).await.unwrap();
        assert!(shown["archived_at"].is_string());
        let refused = scope
            .user(CommandCall::TaskSetState {
                task,
                state: neha::record::TaskState::Ready,
                title: None,
                reason: None,
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("archived"),
            "{}",
            refused.test_message()
        );

        let restored = scope
            .user(CommandCall::ThreadArchive {
                chat: scope.group,
                thread: root,
                archived: false,
            })
            .await
            .unwrap();
        assert_eq!(restored["archived"], json!(false));
        let view = task_view(&scope, task).await;
        assert!(view.archived_at.is_none());
        assert_eq!(view.state, neha::record::TaskState::Completed);
        let default_rows = scope
            .user(CommandCall::TaskList {
                group: Some(scope.group),
                board: None,
                after_task: None,
                limit: None,
                archived: None,
            })
            .await
            .unwrap();
        assert!(
            default_rows
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["task"] == json!(task))
        );
    }

    #[tokio::test]
    async fn group_threads_list_reports_the_earliest_pending_wake_per_thread() {
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let scope = TaskSpace::open().await;
        let first = scope.root(scope.group, "First thread").await;
        let second = scope.root(scope.group, "Second thread").await;
        let third = scope.root(scope.group, "Third thread").await;
        let now = scope.space.plane.expiry.clock().now();
        let later =
            neha::time::Timestamp::from_microseconds(now.as_microseconds() + 900_000_000).unwrap();
        let earlier =
            neha::time::Timestamp::from_microseconds(now.as_microseconds() + 300_000_000).unwrap();
        let wake = |bot, thread, due_at| DeferredWakeRow {
            bot_id: bot,
            chat_id: scope.group,
            thread_id: Some(thread),
            acting_user_id: scope.owner.id,
            origin_run_id: Id::new(),
            origin_message_id: thread,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check CI".to_owned(),
            due_at: Some(due_at),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        };
        for row in [
            wake(scope.scout, first, later),
            wake(scope.helper, first, earlier),
            wake(scope.scout, second, later),
        ] {
            scope
                .space
                .plane
                .store
                .deferred_wakes()
                .upsert_deferred_wake(row)
                .await
                .unwrap();
        }

        let rows = scope
            .user(CommandCall::GroupThreadsList {
                group: scope.group,
                archived: None,
                limit: None,
                before_seq: None,
                before_thread: None,
                threads: None,
            })
            .await
            .unwrap();
        let by_id = |id: Id| {
            rows.as_array()
                .unwrap()
                .iter()
                .find(|row| row["thread"]["id"] == json!(id))
                .unwrap()
                .clone()
        };
        assert_eq!(by_id(first)["next_wake_at"], json!(earlier));
        assert_eq!(by_id(second)["next_wake_at"], json!(later));
        assert!(
            by_id(third).get("next_wake_at").is_none(),
            "a Thread without a pending wake omits next_wake_at"
        );

        scope
            .user(CommandCall::DeferredWakeCancel(
                neha::surface::DeferredWakeCancel {
                    chat: scope.group,
                    thread: Some(first),
                    bot: None,
                },
            ))
            .await
            .unwrap();
        let rows = scope
            .user(CommandCall::GroupThreadsList {
                group: scope.group,
                archived: None,
                limit: None,
                before_seq: None,
                before_thread: None,
                threads: None,
            })
            .await
            .unwrap();
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .find(|row| row["thread"]["id"] == json!(first))
                .unwrap()
                .get("next_wake_at")
                .is_none(),
            "cancelling the pending wake removes next_wake_at"
        );
    }

    #[tokio::test]
    async fn archive_refuses_nonterminal_task_and_archived_container() {
        let scope = TaskSpace::open().await;
        let (task, _root) = create_ready(&scope, Vec::new()).await;
        let refused = scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("completed or canceled"),
            "{}",
            refused.test_message()
        );

        // An ordinary Thread without a Task archives by its initiator and
        // restores through the same command.
        let plain_root = scope.root(scope.group, "A quiet ordinary thread").await;
        let archived = scope
            .user(CommandCall::ThreadArchive {
                chat: scope.group,
                thread: plain_root,
                archived: true,
            })
            .await
            .unwrap();
        assert_eq!(archived["archived"], json!(true));
        let restored = scope
            .user(CommandCall::ThreadArchive {
                chat: scope.group,
                thread: plain_root,
                archived: false,
            })
            .await
            .unwrap();
        assert_eq!(restored["archived"], json!(false));

        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        scope
            .user(CommandCall::GroupArchive {
                group: scope.group,
                archived: true,
            })
            .await
            .unwrap();
        let refused = scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("archived"),
            "{}",
            refused.test_message()
        );
        // The plain Thread stays active: the archived Group refuses every
        // individual archive-state change.
        let refused = scope
            .user(CommandCall::ThreadArchive {
                chat: scope.group,
                thread: plain_root,
                archived: true,
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("archived"),
            "{}",
            refused.test_message()
        );
        assert!(task_view(&scope, task).await.archived_at.is_none());
    }

    #[tokio::test]
    async fn archive_refuses_thread_with_pending_deferred_wake() {
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        let now = scope.space.plane.expiry.clock().now();
        scope
            .space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(DeferredWakeRow {
                bot_id: scope.scout,
                chat_id: scope.group,
                thread_id: Some(root),
                acting_user_id: scope.owner.id,
                origin_run_id: Id::new(),
                origin_message_id: root,
                origin_automation_id: None,
                origin_attended: true,
                externally_tainted: false,
                reason: "wait for CI".to_owned(),
                due_at: Some(
                    neha::time::Timestamp::from_microseconds(now.as_microseconds() + 600_000_000)
                        .unwrap(),
                ),
                consecutive_wakes: 0,
                status: DeferredWakeStatus::Pending,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let refused = scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("deferred wake"),
            "{}",
            refused.test_message()
        );
        scope
            .space
            .plane
            .store
            .deferred_wakes()
            .cancel_pending_deferred_wakes(scope.group, Some(root), None, None, now)
            .await
            .unwrap();
        let archived = scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap();
        assert_eq!(archived["archived"], json!(true));
    }

    #[tokio::test]
    async fn archive_refuses_active_run_and_running_notify_process() {
        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        let run = Id::new();
        let data = json!({
            "run": run,
            "chat": scope.group,
            "bot": scope.scout,
            "command": run,
            "message": root,
        });
        let mut queued = data.clone();
        queued["settles_command"] = json!(false);
        queued["origin"] = json!("user");
        scope
            .space
            .record(
                Id::new(),
                &format!("archive-guard:run:{run}"),
                vec![
                    EventDraft::new(EventKind::RunQueued, Author::Bot(scope.scout), queued)
                        .acting(scope.owner.id),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(scope.scout), data)
                        .acting(scope.owner.id),
                ],
                json!({}),
            )
            .await;
        let refused = scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("active Run"),
            "{}",
            refused.test_message()
        );

        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        let computer = {
            let state = scope.space.plane.state.read().unwrap();
            state.bots[&scope.scout].computer
        };
        let owner_key =
            neha_bot::process_events::owner_key(scope.group, Some(root), scope.owner.id);
        let row = BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-archive".to_owned(),
            bot_id: scope.scout,
            chat_id: scope.group,
            thread_id: Some(root),
            origin_message_id: root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: scope.owner.id,
            owner_key,
            label: "codex · release".to_owned(),
            command_summary: "codex exec 'release'".to_owned(),
            cwd: "/tmp/workspace".to_owned(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        };
        scope
            .space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        let refused = scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("background process"),
            "{}",
            refused.test_message()
        );
    }

    #[tokio::test]
    async fn task_archive_completed_archives_only_completed_tasks() {
        let scope = TaskSpace::open().await;
        let (one, _) = create_ready(&scope, Vec::new()).await;
        let (two, _) = create_ready(&scope, Vec::new()).await;
        let (ready, _) = create_ready(&scope, Vec::new()).await;
        for task in [one, two] {
            scope
                .user(CommandCall::TaskComplete {
                    task,
                    summary: Some("done".to_owned()),
                })
                .await
                .unwrap();
        }
        let result = scope
            .user(CommandCall::TaskArchiveCompleted { chat: scope.group })
            .await
            .unwrap();
        let archived: Vec<Id> = serde_json::from_value(result["archived"].clone()).unwrap();
        assert_eq!(archived.len(), 2);
        assert!(archived.contains(&one) && archived.contains(&two));
        assert_eq!(result["skipped"].as_array().unwrap().len(), 0);
        assert!(task_view(&scope, one).await.archived_at.is_some());
        assert!(task_view(&scope, two).await.archived_at.is_some());
        assert!(task_view(&scope, ready).await.archived_at.is_none());

        let repeat = scope
            .user(CommandCall::TaskArchiveCompleted { chat: scope.group })
            .await
            .unwrap();
        assert_eq!(repeat["archived"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn human_reply_soft_wakes_archived_thread_without_changing_task_state() {
        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap();
        let before = scope
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .len();
        scope
            .user(CommandCall::MessageSend(neha::surface::MessageSend {
                chat: scope.group,
                text: "one more thing".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: Some(root),
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }))
            .await
            .unwrap();
        let view = task_view(&scope, task).await;
        assert!(view.archived_at.is_none());
        assert_eq!(view.state, neha::record::TaskState::Completed);
        let thread = scope
            .space
            .plane
            .store
            .reader()
            .thread(Some(scope.group), root)
            .await
            .unwrap()
            .unwrap();
        assert!(thread.archived_at.is_none());
        let events = scope
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events;
        let tail = &events[before..];
        assert!(tail.iter().any(|event| {
            event.kind == EventKind::ThreadArchived
                && event.data["archived"] == json!(false)
                && event.data["source"] == json!("manual")
        }));
        let messages: Vec<_> = tail
            .iter()
            .filter(|event| event.kind == EventKind::MessageAdded)
            .collect();
        assert_eq!(messages.len(), 1, "no system announcement message");
        assert_eq!(messages[0].data["text"], json!("one more thing"));
    }

    #[tokio::test]
    async fn human_completion_unlocks_dependent_with_user_author_and_runtime_history() {
        let scope = TaskSpace::open().await;
        let (upstream, _) = create_ready(&scope, Vec::new()).await;
        let (downstream, _) = create_ready(&scope, vec![upstream]).await;
        assert_eq!(
            task_view(&scope, downstream).await.state,
            neha::record::TaskState::Waiting
        );
        scope
            .user(CommandCall::TaskComplete {
                task: upstream,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        let events = scope
            .space
            .plane
            .store
            .reader()
            .events_from(neha::seq::Seq::ZERO, 500)
            .await
            .unwrap()
            .events;
        let event = events
            .iter()
            .find(|event| {
                event.kind == EventKind::TaskStateChanged
                    && event.data["task"] == json!(downstream)
                    && event.data["state"] == json!("ready")
            })
            .expect("the dependent ready event");
        assert_eq!(
            event.author,
            Author::User(scope.owner.id),
            "a human completion unlocks dependents under the human author"
        );
        assert_eq!(event.data["source"], json!("runtime"));
        let unlocked = task_view(&scope, downstream).await;
        assert!(
            matches!(
                unlocked.state,
                neha::record::TaskState::Ready | neha::record::TaskState::Claimed
            ),
            "downstream unlocked: {:?}",
            unlocked.state
        );
        let history = unlocked.state_history.as_ref().unwrap();
        let transition = history
            .iter()
            .rev()
            .find(|transition| {
                transition.from == Some(neha::record::TaskState::Waiting)
                    && transition.to == neha::record::TaskState::Ready
            })
            .unwrap_or_else(|| panic!("downstream timeline records waiting -> ready: {history:?}"));
        assert_eq!(
            transition.source,
            neha::record::TaskTransitionSource::Runtime
        );
        assert_eq!(transition.actor, None);
    }

    #[tokio::test]
    async fn bot_task_complete_refuses_in_progress_task_with_undelivered_thread_work() {
        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskSetState {
                task,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .unwrap();
        let run = scope.run_in(scope.group).await;
        let (parent, child, subagent) = (Id::new(), Id::new(), Id::new());
        let bot = scope.scout;
        let owner = scope.owner.id;
        let group = scope.group;
        let drafts = vec![
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({"run": parent, "chat": group, "bot": bot, "command": parent,
                       "message": root, "settles_command": false, "origin": "user"}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({"run": parent, "chat": group, "bot": bot, "command": parent,
                       "message": root}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({"run": child, "chat": group, "bot": bot, "command": child,
                       "message": root, "settles_command": false, "origin": "subagent",
                       "subagent_parent": parent, "subagent": subagent,
                       "subagent_title": "Worker"}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({"run": child, "chat": group, "bot": bot, "command": child,
                       "message": root, "subagent": subagent}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run": child, "status": "succeeded", "subagents_pending": false}),
            )
            .acting(owner),
        ];
        scope
            .space
            .record(Id::new(), "pending-thread-delivery", drafts, json!({}))
            .await;
        let refused = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            task,
            Some("done".to_owned()),
        )
        .await
        .expect_err("an undelivered child in an in-progress Task thread must refuse completion");
        assert!(
            refused.test_message().contains("cannot complete Task")
                && refused.test_message().contains("undelivered"),
            "{}",
            refused.test_message()
        );
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::InProgress
        );
    }

    #[tokio::test]
    async fn bot_task_complete_refuses_in_progress_task_with_unanswered_thread_approval() {
        let scope = TaskSpace::open().await;
        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskSetState {
                task,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .unwrap();
        let run = scope.run_in(scope.group).await;
        let waiting_run = Id::new();
        let approval = Id::new();
        let bot = scope.scout;
        let owner = scope.owner.id;
        let group = scope.group;
        let computer = {
            let state = scope.space.plane.state.read().unwrap();
            state.bots[&bot].computer
        };
        let drafts = vec![
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({"run": waiting_run, "chat": group, "bot": bot,
                       "command": waiting_run, "message": root,
                       "settles_command": false, "origin": "user"}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({"run": waiting_run, "chat": group, "bot": bot,
                       "command": waiting_run, "message": root}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                json!({"approval": approval, "run": waiting_run, "bot": bot,
                       "computer": computer, "chat": group, "acting": owner,
                       "action": Id::new(), "index": 0, "step": 1,
                       "call": "call-approval", "tool": "shell",
                       "arguments": {"command": "true"},
                       "summary": "run a shell command", "reason": "rule",
                       "cautions": [], "expires_at": "2030-01-01T00:00:00Z"}),
            )
            .acting(owner),
        ];
        scope
            .space
            .record(Id::new(), "pending-thread-approval", drafts, json!({}))
            .await;
        let refused = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            task,
            Some("done".to_owned()),
        )
        .await
        .expect_err("an unanswered approval in an in-progress Task thread must refuse completion");
        assert!(
            refused.test_message().contains("cannot complete Task")
                && refused.test_message().contains("unanswered wait"),
            "{}",
            refused.test_message()
        );
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::InProgress
        );
    }

    #[tokio::test]
    async fn human_state_changes_cascade_stop_bound_run_and_subagents() {
        for target in [
            neha::record::TaskState::InProgress,
            neha::record::TaskState::Blocked,
        ] {
            let scope = TaskSpace::open().await;
            let (task, root) = create_ready(&scope, Vec::new()).await;
            let (parent, child, subagent) = (Id::new(), Id::new(), Id::new());
            let bot = scope.scout;
            let owner = scope.owner.id;
            let group = scope.group;
            let drafts = vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": parent, "chat": group, "bot": bot, "command": parent,
                           "message": root, "settles_command": false, "origin": "board_task"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": parent, "chat": group, "bot": bot, "command": parent,
                           "message": root}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": child, "chat": group, "bot": bot, "command": child,
                           "message": root, "settles_command": false, "origin": "subagent",
                           "subagent_parent": parent, "subagent": subagent,
                           "subagent_title": "Child"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": child, "chat": group, "bot": bot, "command": child,
                           "message": root, "subagent": subagent}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({"task": task, "state": "claimed", "run": parent, "bot": bot,
                           "by": owner, "source": "runtime"}),
                )
                .acting(owner),
            ];
            scope
                .space
                .record(Id::new(), "claimed-with-subagent", drafts, json!({}))
                .await;
            let bound = task_view(&scope, task).await;
            assert_eq!(bound.state, neha::record::TaskState::Claimed);
            assert_eq!(bound.active_run, Some(parent));
            let result = scope
                .user(CommandCall::TaskSetState {
                    task,
                    state: target,
                    title: None,
                    reason: if target == neha::record::TaskState::Blocked {
                        Some("pause".to_owned())
                    } else {
                        None
                    },
                })
                .await
                .unwrap();
            let wire = if target == neha::record::TaskState::InProgress {
                "in_progress"
            } else {
                "blocked"
            };
            assert_eq!(result["state"], json!(wire));
            let changed = task_view(&scope, task).await;
            assert_eq!(changed.state, target);
            assert_eq!(changed.active_run, None);
            assert_eq!(changed.claimed_by, None);
            let events = scope
                .space
                .plane
                .store
                .reader()
                .events_from(neha::seq::Seq::ZERO, 500)
                .await
                .unwrap()
                .events;
            for stopped in [parent, child] {
                assert!(
                    events.iter().any(|event| {
                        event.kind == EventKind::RunFinished
                            && event.data["run"] == json!(stopped)
                            && event.data["status"] == json!("cancelled")
                    }),
                    "Run {stopped} stops with the claim"
                );
            }
        }
    }

    #[tokio::test]
    async fn bot_task_complete_checks_group_run_ownership_and_manager_branch() {
        let scope = TaskSpace::open().await;
        let (task, _) = create_ready(&scope, Vec::new()).await;
        let bound = task_view(&scope, task)
            .await
            .active_run
            .expect("bound claim run");
        let other = scope.run_in(scope.group).await;
        let wrong_group = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(bound),
            scope.board,
            task,
            None,
        )
        .await
        .expect_err("a Run cannot complete a Task in another container");
        assert_eq!(wrong_group.code(), neha::error::ErrorCode::NotFound);
        let other_run = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(other),
            scope.group,
            task,
            None,
        )
        .await
        .expect_err("another active Run cannot complete a Task bound elsewhere");
        assert!(
            other_run
                .test_message()
                .contains("another active Run owns this Task"),
            "{}",
            other_run.test_message()
        );

        // A Group manager may complete a Task owned by another User.
        let other_owner = Id::new();
        let managed = Id::new();
        scope
            .space
            .record(
                Id::new(),
                "manager-owned-task",
                vec![EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(scope.owner.id),
                    json!({
                        "task": managed,
                        "group": scope.group,
                        "root_message": root_for(&scope, managed).await,
                        "owner": other_owner,
                        "assignee": scope.scout,
                        "state": "ready",
                    }),
                )],
                json!({}),
            )
            .await;
        let run = scope.run_in(scope.group).await;
        let (result, _) = crate::commands::complete_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            managed,
            Some("manager completed".to_owned()),
        )
        .await
        .expect("a Group manager completes another User's Task");
        assert_eq!(result["state"], json!("completed"));
        assert_eq!(
            task_view(&scope, managed).await.state,
            neha::record::TaskState::Completed
        );
    }

    async fn root_for(scope: &TaskSpace, _task: Id) -> Id {
        // A Task needs a root Message in its Group; any existing Group Message
        // is enough for the manager fixture.
        let root = Id::new();
        scope
            .space
            .record(
                Id::new(),
                &format!("manager-root:{root}"),
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(scope.owner.id),
                    json!({"message": root, "chat": scope.group, "text": "manager root"}),
                )],
                json!({}),
            )
            .await;
        root
    }

    #[tokio::test]
    async fn unbound_blocked_task_returns_to_ready_for_user_and_bot() {
        let scope = TaskSpace::open().await;
        let (human_task, _) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskSetState {
                task: human_task,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("paused".to_owned()),
            })
            .await
            .unwrap();
        let resumed = scope
            .user(CommandCall::TaskSetState {
                task: human_task,
                state: neha::record::TaskState::Ready,
                title: None,
                reason: None,
            })
            .await
            .expect("an unbound blocked Task returns to ready for its User");
        assert!(
            matches!(
                resumed["state"].as_str(),
                Some("ready" | "waiting" | "claimed")
            ),
            "{}",
            resumed
        );

        let (bot_task, _) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskSetState {
                task: bot_task,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("paused".to_owned()),
            })
            .await
            .unwrap();
        let run = scope.run_in(scope.group).await;
        let (bot_ready, _) = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            Id::new(),
            false,
            bot_task,
            Some(neha::record::TaskState::Ready),
            None,
            None,
            None,
        )
        .await
        .expect("an unbound blocked Task returns to ready for its Bot");
        assert!(
            matches!(
                bot_ready["state"].as_str(),
                Some("ready" | "waiting" | "claimed")
            ),
            "{}",
            bot_ready
        );
    }

    #[tokio::test]
    async fn bot_task_fail_rejects_invalid_reason_as_invalid_argument() {
        let scope = TaskSpace::open().await;
        let (task, _) = create_ready(&scope, Vec::new()).await;
        let bound_run = task_view(&scope, task)
            .await
            .active_run
            .expect("bound claim run");

        for invalid in [
            "   ".to_owned(),
            "line1\nline2".to_owned(),
            "x".repeat(neha::record::MAX_TASK_REASON_CHARS + 1),
        ] {
            let err = crate::commands::settle_from_bot(
                scope.write(),
                scope.board_run(bound_run),
                scope.group,
                task,
                neha::record::TaskState::Failed,
                Some(invalid.clone()),
            )
            .await
            .expect_err("invalid task_fail reason must fail before write");
            assert_eq!(
                err.code(),
                neha::error::ErrorCode::InvalidArgument,
                "invalid reason {invalid:?} must return 400 InvalidArgument, got: {}",
                err.test_message()
            );
        }
        assert_eq!(
            task_view(&scope, task).await.state,
            neha::record::TaskState::Claimed
        );
    }

    #[tokio::test]
    async fn in_progress_task_fail_allows_only_the_assignee_and_keeps_release_bound() {
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let scope = TaskSpace::open().await;
        let created = scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                title: None,
                text: "Blocked work".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: None,
                assignee: Some(scope.scout),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let task: Id = serde_json::from_value(created["task"].clone()).unwrap();
        let root: Id = serde_json::from_value(created["message"].clone()).unwrap();
        scope
            .user(CommandCall::TaskSetState {
                task,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .unwrap();
        let in_progress = task_view(&scope, task).await;
        assert_eq!(in_progress.state, neha::record::TaskState::InProgress);
        assert_eq!(in_progress.active_run, None);
        assert_eq!(in_progress.assignee, Some(scope.scout));

        let now = scope.space.plane.expiry.clock().now();
        scope
            .space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(DeferredWakeRow {
                bot_id: scope.scout,
                chat_id: scope.group,
                thread_id: Some(root),
                acting_user_id: scope.owner.id,
                origin_run_id: Id::new(),
                origin_message_id: root,
                origin_automation_id: None,
                origin_attended: true,
                externally_tainted: false,
                reason: "wait for CI".to_owned(),
                due_at: Some(
                    neha::time::Timestamp::from_microseconds(now.as_microseconds() + 600_000_000)
                        .unwrap(),
                ),
                consecutive_wakes: 0,
                status: DeferredWakeStatus::Pending,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let run = scope.run_in(scope.group).await;
        let (failed, _) = crate::commands::settle_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            task,
            neha::record::TaskState::Failed,
            Some("hard blocker".to_owned()),
        )
        .await
        .expect("the assignee Bot may fail an in_progress Task");
        assert_eq!(failed["state"], json!("failed"));
        let view = task_view(&scope, task).await;
        assert_eq!(view.state, neha::record::TaskState::Failed);
        assert_eq!(view.state_reason.as_deref(), Some("hard blocker"));
        assert!(
            scope
                .space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(scope.group, Some(root))
                .await
                .unwrap()
                .is_empty(),
            "in_progress task_fail clears the Thread's pending deferred wake"
        );

        // A non-assignee Bot cannot fail the in_progress Task.
        let created = scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                title: None,
                text: "Another Task".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: None,
                assignee: Some(scope.scout),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let other_task: Id = serde_json::from_value(created["task"].clone()).unwrap();
        scope
            .user(CommandCall::TaskSetState {
                task: other_task,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .unwrap();
        let helper_message = Id::new();
        let helper_run = Id::new();
        let helper_command = Id::new();
        scope
            .space
            .record(
                Id::new(),
                "helper-run-for-task-fail",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(scope.owner.id),
                        json!({
                            "message": helper_message,
                            "chat": scope.group,
                            "text": "Helper work",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(scope.helper),
                        json!({
                            "run": helper_run,
                            "chat": scope.group,
                            "bot": scope.helper,
                            "command": helper_command,
                            "message": helper_message,
                            "origin": "user",
                        }),
                    )
                    .acting(scope.owner.id),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(scope.helper),
                        json!({
                            "run": helper_run,
                            "chat": scope.group,
                            "bot": scope.helper,
                            "command": helper_command,
                            "message": helper_message,
                        }),
                    )
                    .acting(scope.owner.id),
                ],
                json!({}),
            )
            .await;
        let refused = crate::commands::settle_from_bot(
            scope.write(),
            BoardRun {
                bot: scope.helper,
                run: helper_run,
                acting: scope.owner.id,
            },
            scope.group,
            other_task,
            neha::record::TaskState::Failed,
            Some("not my Task".to_owned()),
        )
        .await
        .expect_err("a non-assignee Bot cannot fail an in_progress Task");
        assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);
        assert_eq!(
            task_view(&scope, other_task).await.state,
            neha::record::TaskState::InProgress
        );

        // `task_release` stays bound-only: an unbound in_progress Task is refused.
        let release_run = scope.run_in(scope.group).await;
        let release_refused = crate::commands::settle_from_bot(
            scope.write(),
            scope.board_run(release_run),
            scope.group,
            other_task,
            neha::record::TaskState::Ready,
            None,
        )
        .await
        .expect_err("task_release must remain bound to an active claim");
        assert_eq!(release_refused.code(), neha::error::ErrorCode::Forbidden);
        assert_eq!(
            task_view(&scope, other_task).await.state,
            neha::record::TaskState::InProgress
        );
    }

    #[tokio::test]
    async fn in_progress_task_fail_refuses_a_task_in_another_group_and_keeps_its_wake() {
        use neha_record::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

        let scope = TaskSpace::open().await;
        let other_group = Id::new();
        scope
            .space
            .record(
                Id::new(),
                "other-group-for-cross-container-fail",
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(scope.owner.id),
                        json!({
                            "group": other_group,
                            "name": "Other Group",
                            "owner": scope.owner.id,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(scope.owner.id),
                        json!({
                            "group": other_group,
                            "principal": {"kind": "bot", "id": scope.scout},
                            "role": "post",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let created = scope
            .user(CommandCall::TaskCreate {
                group: other_group,
                title: None,
                text: "Work in the other group".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: None,
                assignee: Some(scope.scout),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let other_task: Id = serde_json::from_value(created["task"].clone()).unwrap();
        let other_root: Id = serde_json::from_value(created["message"].clone()).unwrap();
        scope
            .user(CommandCall::TaskSetState {
                task: other_task,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .unwrap();
        let now = scope.space.plane.expiry.clock().now();
        scope
            .space
            .plane
            .store
            .deferred_wakes()
            .upsert_deferred_wake(DeferredWakeRow {
                bot_id: scope.scout,
                chat_id: other_group,
                thread_id: Some(other_root),
                acting_user_id: scope.owner.id,
                origin_run_id: Id::new(),
                origin_message_id: other_root,
                origin_automation_id: None,
                origin_attended: true,
                externally_tainted: false,
                reason: "wait for CI".to_owned(),
                due_at: Some(
                    neha::time::Timestamp::from_microseconds(now.as_microseconds() + 600_000_000)
                        .unwrap(),
                ),
                consecutive_wakes: 0,
                status: DeferredWakeStatus::Pending,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();

        // The active Run lives in `scope.group`; it must not settle a Task in
        // `other_group` even when the Bot holds Post authority there.
        let run = scope.run_in(scope.group).await;
        let refused = crate::commands::settle_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            other_task,
            neha::record::TaskState::Failed,
            Some("cross-container".to_owned()),
        )
        .await
        .expect_err("a Run in another Group cannot fail an in_progress Task");
        assert_eq!(refused.code(), neha::error::ErrorCode::NotFound);
        let unchanged = task_view(&scope, other_task).await;
        assert_eq!(unchanged.state, neha::record::TaskState::InProgress);
        assert_eq!(unchanged.state_reason, None);
        assert_eq!(
            scope
                .space
                .plane
                .store
                .deferred_wakes()
                .pending_deferred_wakes_for_scope(other_group, Some(other_root))
                .await
                .unwrap()
                .len(),
            1,
            "a refused cross-container task_fail leaves the target Thread's wake untouched"
        );
    }

    #[tokio::test]
    async fn unbound_blocked_task_excluded_from_bound_tasks_and_survives_archive_and_grant_revoke()
    {
        let scope = TaskSpace::open().await;
        let member = crate::identity::Account {
            id: Id::new(),
            display_name: "Member".to_owned(),
            role: neha::role::Role::Member,
            is_admin: false,
        };
        scope
            .space
            .record(
                Id::new(),
                "board-tasks:member-join",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member.id),
                        json!({"display_name": "Member", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::BotAccessChanged,
                        Author::User(scope.owner.id),
                        json!({
                            "bot": scope.scout,
                            "access": {"kind": "everyone"},
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardGrantSet,
                        Author::User(scope.owner.id),
                        json!({
                            "board": scope.board,
                            "principal": {"kind": "user", "id": member.id},
                            "role": "post",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;

        let session = crate::identity::Session {
            id: Id::new(),
            kind: "web".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
            channel_kind: None,
        };
        let created = crate::commands::execute(
            &scope.space.context(),
            &member,
            &session,
            Id::new(),
            CommandCall::TaskCreate {
                group: scope.board,
                title: None,
                text: "Wait on product sign-off".to_owned(),
                state: None,
                start_run: None,
                assignee: Some(scope.scout),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            },
        )
        .await
        .unwrap()
        .result;
        let task: Id = serde_json::from_value(created["task"].clone()).unwrap();

        scope
            .user(CommandCall::TaskSetState {
                task,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("waiting on decision".to_owned()),
            })
            .await
            .unwrap();
        let blocked = task_view(&scope, task).await;
        assert_eq!(blocked.state, neha::record::TaskState::Blocked);
        assert_eq!(blocked.active_run, None);
        assert_eq!(blocked.state_reason.as_deref(), Some("waiting on decision"));

        let bound = scope
            .space
            .plane
            .store
            .reader()
            .bound_tasks(Some(scope.board), None)
            .await
            .unwrap();
        assert!(
            bound.is_empty(),
            "unbound blocked Task must not appear in bound_tasks: {bound:?}"
        );

        scope
            .user(CommandCall::BoardGrantRevoke {
                board: scope.board,
                principal: neha::record::GroupPrincipal::User { id: member.id },
            })
            .await
            .unwrap();
        let after_revoke = task_view(&scope, task).await;
        assert_eq!(after_revoke.state, neha::record::TaskState::Blocked);
        assert_eq!(
            after_revoke.state_reason.as_deref(),
            Some("waiting on decision")
        );

        scope
            .user(CommandCall::BoardArchive {
                board: scope.board,
                archived: true,
            })
            .await
            .unwrap();
        let after_archive = task_view(&scope, task).await;
        assert_eq!(after_archive.state, neha::record::TaskState::Blocked);
        assert_eq!(
            after_archive.state_reason.as_deref(),
            Some("waiting on decision")
        );
    }

    #[tokio::test]
    async fn task_set_state_rejects_disallowed_transitions_and_allows_in_progress_or_blocked_to_waiting()
     {
        let scope = TaskSpace::open().await;
        let run = scope.run_in(scope.group).await;

        // 1. Draft -> Blocked still fails with 400 for both User and Bot,
        //    while Draft -> InProgress succeeds for both without scheduling.
        let draft = serde_json::from_value::<Id>(
            scope
                .user(CommandCall::TaskCreate {
                    group: scope.group,
                    title: None,
                    text: "Draft task".to_owned(),
                    state: Some(neha::record::TaskState::Draft),
                    start_run: None,
                    assignee: Some(scope.scout),
                    tags: Vec::new(),
                    needs: Vec::new(),
                    file_ids: None,
                    source_chat: None,
                })
                .await
                .unwrap()["task"]
                .clone(),
        )
        .unwrap();
        let user_err = scope
            .user(CommandCall::TaskSetState {
                task: draft,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("waiting".to_owned()),
            })
            .await
            .expect_err("Draft -> Blocked must be rejected for User");
        assert_eq!(user_err.code(), neha::error::ErrorCode::InvalidArgument);

        let bot_err = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            Id::new(),
            false,
            draft,
            Some(neha::record::TaskState::Blocked),
            None,
            None,
            Some("waiting".to_owned()),
        )
        .await
        .expect_err("Draft -> Blocked must be rejected for Bot");
        assert_eq!(bot_err.code(), neha::error::ErrorCode::InvalidArgument);

        scope
            .user(CommandCall::TaskSetState {
                task: draft,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .expect("User may move Draft directly to InProgress");
        assert_eq!(
            task_view(&scope, draft).await.state,
            neha::record::TaskState::InProgress
        );
        scope
            .user(CommandCall::TaskSetState {
                task: draft,
                state: neha::record::TaskState::Draft,
                title: None,
                reason: None,
            })
            .await
            .unwrap();
        crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            Id::new(),
            false,
            draft,
            Some(neha::record::TaskState::InProgress),
            None,
            None,
            None,
        )
        .await
        .expect("Bot may move Draft directly to InProgress");
        assert_eq!(
            task_view(&scope, draft).await.state,
            neha::record::TaskState::InProgress
        );

        // 2. Completed -> Blocked fails with 400 for both User and Bot.
        let (completed_task, _) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task: completed_task,
                summary: None,
            })
            .await
            .unwrap();
        let user_err = scope
            .user(CommandCall::TaskSetState {
                task: completed_task,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("blocked".to_owned()),
            })
            .await
            .expect_err("Completed -> Blocked must be rejected for User");
        assert_eq!(user_err.code(), neha::error::ErrorCode::InvalidArgument);
        let bot_err = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            Id::new(),
            false,
            completed_task,
            Some(neha::record::TaskState::Blocked),
            None,
            None,
            Some("blocked".to_owned()),
        )
        .await
        .expect_err("Completed -> Blocked must be rejected for Bot");
        assert_eq!(bot_err.code(), neha::error::ErrorCode::InvalidArgument);

        // 3. Failed -> Blocked fails with 400 for both User and Bot.
        let (failed_task, _) = create_ready(&scope, Vec::new()).await;
        let bound_run = task_view(&scope, failed_task)
            .await
            .active_run
            .expect("bound run");
        crate::commands::settle_from_bot(
            scope.write(),
            scope.board_run(bound_run),
            scope.group,
            failed_task,
            neha::record::TaskState::Failed,
            Some("failed build".to_owned()),
        )
        .await
        .unwrap();
        let user_err = scope
            .user(CommandCall::TaskSetState {
                task: failed_task,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("blocked".to_owned()),
            })
            .await
            .expect_err("Failed -> Blocked must be rejected for User");
        assert_eq!(user_err.code(), neha::error::ErrorCode::InvalidArgument);
        let bot_err = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            Id::new(),
            false,
            failed_task,
            Some(neha::record::TaskState::Blocked),
            None,
            None,
            Some("blocked".to_owned()),
        )
        .await
        .expect_err("Failed -> Blocked must be rejected for Bot");
        assert_eq!(bot_err.code(), neha::error::ErrorCode::InvalidArgument);

        // 4. InProgress and unbound Blocked with an incomplete dependency
        // cleanly transition to Waiting when set to Ready (both User and Bot).
        let (prereq, _) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task: prereq,
                summary: None,
            })
            .await
            .unwrap();
        let (dep_in_progress, _) = create_ready(&scope, vec![prereq]).await;
        let (dep_blocked, _) = create_ready(&scope, vec![prereq]).await;
        scope
            .user(CommandCall::TaskSetState {
                task: dep_in_progress,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .unwrap();
        scope
            .user(CommandCall::TaskSetState {
                task: dep_blocked,
                state: neha::record::TaskState::Blocked,
                title: None,
                reason: Some("waiting on prereq".to_owned()),
            })
            .await
            .unwrap();
        // Reopen prereq so the dependency is incomplete again.
        scope
            .user(CommandCall::TaskSetState {
                task: prereq,
                state: neha::record::TaskState::InProgress,
                title: None,
                reason: None,
            })
            .await
            .unwrap();

        let res_ip = scope
            .user(CommandCall::TaskSetState {
                task: dep_in_progress,
                state: neha::record::TaskState::Ready,
                title: None,
                reason: None,
            })
            .await
            .expect("InProgress -> Waiting succeeds when a dependency is incomplete");
        assert_eq!(res_ip["state"], json!("waiting"));
        assert_eq!(
            task_view(&scope, dep_in_progress).await.state,
            neha::record::TaskState::Waiting
        );

        let (res_blocked, _) = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            Id::new(),
            false,
            dep_blocked,
            Some(neha::record::TaskState::Ready),
            None,
            None,
            None,
        )
        .await
        .expect("unbound Blocked -> Waiting succeeds when a dependency is incomplete");
        assert_eq!(res_blocked["state"], json!("waiting"));
        assert_eq!(
            task_view(&scope, dep_blocked).await.state,
            neha::record::TaskState::Waiting
        );
    }

    #[tokio::test]
    async fn task_set_state_metadata_only_updates_in_place_and_schedules_ready_reassignment() {
        let scope = TaskSpace::open().await;

        // 1. Create a Ready Task assigned to Helper so it is unconditionally Claimed.
        let created = scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                title: Some("Initial rough title".to_owned()),
                text: "Ship cache eviction".to_owned(),
                state: Some(neha::record::TaskState::Ready),
                start_run: None,
                assignee: Some(scope.helper),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let claimed = scope.task(&created["task"]).await;
        assert_eq!(claimed.state, neha::record::TaskState::Claimed);
        let claiming_run = claimed
            .active_run
            .expect("assigned Ready Task must be claimed by Helper");
        assert_eq!(claimed.claimed_by, Some(scope.helper));
        let history_before = claimed.state_history.as_ref().map_or(0, Vec::len);

        // Metadata-only title update refines title in place without unbinding the
        // claimed Run or appending a TaskStateChanged transition.
        let (refined, refined_queued) = crate::commands::set_state_from_bot(
            scope.write(),
            crate::commands::BoardRun {
                bot: scope.helper,
                run: claiming_run,
                acting: scope.owner.id,
            },
            scope.group,
            Id::new(),
            false,
            claimed.task,
            None,
            Some("Cache eviction rollout".to_owned()),
            None,
            None,
        )
        .await
        .expect("metadata-only title refinement on a claimed Task must succeed");
        assert!(refined_queued.is_empty());
        assert_eq!(refined["state"], json!("claimed"));
        assert_eq!(refined["title"], json!("Cache eviction rollout"));
        let refined_view = scope.task(&created["task"]).await;
        assert_eq!(refined_view.state, neha::record::TaskState::Claimed);
        assert_eq!(refined_view.active_run, Some(claiming_run));
        assert_eq!(refined_view.claimed_by, Some(scope.helper));
        assert_eq!(
            refined_view.title.as_deref(),
            Some("Cache eviction rollout")
        );
        assert_eq!(
            refined_view.state_history.as_ref().map_or(0, Vec::len),
            history_before,
            "metadata-only title update must not append a state transition"
        );

        // Re-specifying the unchanged assignee with no state or title is a no-op
        // that writes no events.
        let events_before = scope
            .space
            .plane
            .store
            .reader()
            .events_from(neha::seq::Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .len();
        let (noop, noop_queued) = crate::commands::set_state_from_bot(
            scope.write(),
            crate::commands::BoardRun {
                bot: scope.helper,
                run: claiming_run,
                acting: scope.owner.id,
            },
            scope.group,
            Id::new(),
            false,
            claimed.task,
            None,
            None,
            Some(scope.helper),
            None,
        )
        .await
        .expect("unchanged assignee metadata call succeeds as a no-op");
        assert!(noop_queued.is_empty());
        assert_eq!(noop["state"], json!("claimed"));
        let events_after = scope
            .space
            .plane
            .store
            .reader()
            .events_from(neha::seq::Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .len();
        assert_eq!(events_after, events_before);

        // Empty call (no state/title/assignee) is rejected.
        let empty_err = crate::commands::set_state_from_bot(
            scope.write(),
            crate::commands::BoardRun {
                bot: scope.helper,
                run: claiming_run,
                acting: scope.owner.id,
            },
            scope.group,
            Id::new(),
            false,
            claimed.task,
            None,
            None,
            None,
            None,
        )
        .await
        .expect_err("empty set_state_from_bot must be rejected");
        assert_eq!(empty_err.code(), neha::error::ErrorCode::InvalidArgument);

        // Another Run cannot mutate a claimed Task even with state=None.
        let other_run = scope.run_in(scope.group).await;
        let conflict_err = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(other_run),
            scope.group,
            Id::new(),
            false,
            claimed.task,
            None,
            Some("Hijacked title".to_owned()),
            None,
            None,
        )
        .await
        .expect_err("non-owning Run must not update a claimed Task");
        assert_eq!(conflict_err.code(), neha::error::ErrorCode::Conflict);

        // 2. On an unclaimed Ready Task, pure title refinement does not schedule,
        //    while reassigning to an idle Bot (state=None, assignee=Some) schedules it.
        // Fill Scout's remaining concurrency slots so the Ready Task assigned to
        // Scout stays unclaimed in Ready until reassigned to idle Helper.
        let max_per_bot = scope.space.plane.effective_max_concurrent_runs_per_bot();
        for _ in 1..max_per_bot {
            scope.run_in(scope.group).await;
        }
        let ready_created = scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                title: Some("Queued work".to_owned()),
                text: "Waiting for scout".to_owned(),
                state: Some(neha::record::TaskState::Ready),
                start_run: None,
                assignee: Some(scope.scout),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let ready_task = scope.task(&ready_created["task"]).await;
        // Scout is busy with `other_run`, so the Ready Task stays unclaimed.
        assert_eq!(ready_task.state, neha::record::TaskState::Ready);

        // Finish Helper's earlier run so Helper is idle and can claim upon reassignment.
        scope
            .space
            .record(
                Id::new(),
                "finish-helper-run-for-reassign-test",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(scope.helper),
                        json!({
                            "run": claiming_run,
                            "status": "succeeded",
                            "subagents_pending": false,
                        }),
                    )
                    .acting(scope.owner.id),
                ],
                json!({}),
            )
            .await;

        let (title_only, title_only_queued) = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(other_run),
            scope.group,
            Id::new(),
            false,
            ready_task.task,
            None,
            Some("Clarified queued work".to_owned()),
            None,
            None,
        )
        .await
        .expect("title refinement on Ready Task succeeds");
        assert_eq!(title_only["state"], json!("ready"));
        assert!(
            title_only_queued.is_empty(),
            "pure title refinement must not trigger scheduling: {title_only_queued:?}"
        );

        let (reassigned, reassigned_queued) = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(other_run),
            scope.group,
            Id::new(),
            false,
            ready_task.task,
            None,
            None,
            Some(scope.helper),
            None,
        )
        .await
        .expect("reassigning a Ready Task with state=None succeeds");
        assert_eq!(reassigned["assignee"], json!(scope.helper));
        assert!(
            reassigned_queued.contains(&scope.helper),
            "reassigning a Ready Task to idle Helper must schedule Helper: {reassigned_queued:?}"
        );
        let reassigned_view = scope.task(&ready_created["task"]).await;
        assert_eq!(reassigned_view.state, neha::record::TaskState::Claimed);
        assert_eq!(reassigned_view.claimed_by, Some(scope.helper));

        // 3. Canceled Task refuses metadata-only updates.
        let canceled_created = scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                title: Some("Canceled item".to_owned()),
                text: "Drop this".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: None,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            })
            .await
            .unwrap();
        let canceled_id: Id = canceled_created["task"].as_str().unwrap().parse().unwrap();
        scope
            .user(CommandCall::TaskCancel { task: canceled_id })
            .await
            .unwrap();
        let canceled_err = crate::commands::set_state_from_bot(
            scope.write(),
            scope.board_run(other_run),
            scope.group,
            Id::new(),
            false,
            canceled_id,
            None,
            Some("Late rename".to_owned()),
            None,
            None,
        )
        .await
        .expect_err("canceled Task must refuse metadata-only update");
        assert_eq!(canceled_err.code(), neha::error::ErrorCode::InvalidArgument);
    }

    #[tokio::test]
    async fn archived_thread_refuses_task_promote_and_bot_attach() {
        let scope = TaskSpace::open().await;
        let plain_root = scope.root(scope.group, "Archived topic").await;
        scope
            .user(CommandCall::ThreadArchive {
                chat: scope.group,
                thread: plain_root,
                archived: true,
            })
            .await
            .unwrap();
        let refused = scope
            .user(CommandCall::TaskPromote {
                message: plain_root,
                board: None,
                title: Some("Should not exist".to_owned()),
                state: None,
                assignee: Some(scope.helper),
                tags: Vec::new(),
                needs: Vec::new(),
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("Thread is archived"),
            "{}",
            refused.test_message()
        );
        assert!(scope.tasks(scope.group).await.is_empty());

        let run = Id::new();
        let mut queued = json!({
            "run": run,
            "chat": scope.group,
            "bot": scope.scout,
            "command": run,
            "message": plain_root,
        });
        queued["settles_command"] = json!(false);
        queued["origin"] = json!("user");
        scope
            .space
            .record(
                Id::new(),
                "seed-archived-thread-bot-attach",
                vec![
                    EventDraft::new(EventKind::RunQueued, Author::Bot(scope.scout), queued)
                        .acting(scope.owner.id),
                ],
                json!({}),
            )
            .await;
        let refused = crate::commands::attach_from_bot(
            scope.write(),
            scope.board_run(run),
            scope.group,
            Id::new(),
            None,
            None,
            false,
            Some("Should not attach".to_owned()),
            None,
            Vec::new(),
            Vec::new(),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.test_message().contains("Thread is archived"),
            "{}",
            refused.test_message()
        );
        assert!(scope.tasks(scope.group).await.is_empty());

        let (task, root) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        scope
            .user(CommandCall::TaskArchive {
                task,
                archived: true,
            })
            .await
            .unwrap();
        let refused = scope
            .user(CommandCall::TaskPromote {
                message: root,
                board: None,
                title: Some("Duplicate".to_owned()),
                state: None,
                assignee: Some(scope.helper),
                tags: Vec::new(),
                needs: Vec::new(),
            })
            .await
            .unwrap_err();
        assert!(
            refused.test_message().contains("Thread is archived"),
            "{}",
            refused.test_message()
        );
    }

    #[tokio::test]
    async fn archived_prerequisite_still_satisfies_dependent_updates() {
        let scope = TaskSpace::open().await;
        let (prerequisite, _) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task: prerequisite,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        let (dependent, _) = create_ready(&scope, vec![prerequisite]).await;
        scope
            .user(CommandCall::TaskArchive {
                task: prerequisite,
                archived: true,
            })
            .await
            .unwrap();
        let updated = scope
            .user(CommandCall::TaskUpdate {
                task: dependent,
                title: Some("Still editable".to_owned()),
                clear_title: None,
                clear_assignee: None,
                assignee: None,
                tags: Some(vec!["kept".to_owned()]),
                needs: Some(vec![prerequisite]),
            })
            .await
            .unwrap();
        assert_eq!(updated["task"], json!(dependent));
        let updated_view = task_view(&scope, dependent).await;
        assert_eq!(updated_view.title.as_deref(), Some("Still editable"));
        assert_eq!(updated_view.needs, vec![prerequisite]);

        let promoted_root = scope.root(scope.group, "Dependent promoted topic").await;
        let promoted = scope
            .user(CommandCall::TaskPromote {
                message: promoted_root,
                board: None,
                title: Some("Dependent promoted".to_owned()),
                state: None,
                assignee: Some(scope.helper),
                tags: Vec::new(),
                needs: vec![prerequisite],
            })
            .await
            .unwrap();
        assert_eq!(promoted["state"], json!("ready"));
    }

    #[tokio::test]
    async fn read_role_member_cannot_archive_own_thread_or_task() {
        let scope = TaskSpace::open().await;
        let member = crate::identity::Account {
            id: Id::new(),
            ..account(false)
        };
        let member_session = crate::identity::Session {
            id: Id::new(),
            kind: "web".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
            channel_kind: None,
        };
        scope
            .space
            .record(
                Id::new(),
                "seed-read-role-archive-member",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member.id),
                        json!({"display_name": "Linus", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(scope.owner.id),
                        json!({
                            "group": scope.group,
                            "principal": {"kind": "user", "id": member.id},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotAccessChanged,
                        Author::User(scope.owner.id),
                        json!({
                            "bot": scope.scout,
                            "access": {"kind": "everyone"},
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let created = crate::commands::execute(
            &scope.space.context(),
            &member,
            &member_session,
            Id::new(),
            CommandCall::TaskCreate {
                group: scope.group,
                title: Some("Member's Task".to_owned()),
                text: "Member work".to_owned(),
                state: Some(neha::record::TaskState::Ready),
                start_run: None,
                assignee: Some(scope.scout),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            },
        )
        .await
        .unwrap()
        .result;
        let task: Id = serde_json::from_value(created["task"].clone()).unwrap();
        let task_root: Id = serde_json::from_value(created["message"].clone()).unwrap();
        crate::commands::execute(
            &scope.space.context(),
            &member,
            &member_session,
            Id::new(),
            CommandCall::TaskComplete {
                task,
                summary: Some("done".to_owned()),
            },
        )
        .await
        .unwrap();
        let plain_root = Id::new();
        scope
            .space
            .record(
                Id::new(),
                "member-authored-thread",
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(member.id),
                    json!({"message": plain_root, "chat": scope.group, "text": "Member thread"}),
                )],
                json!({}),
            )
            .await;

        scope
            .user(CommandCall::GroupGrantSet {
                group: scope.group,
                principal: neha::record::GroupPrincipal::User { id: member.id },
                role: neha::record::GroupRole::Read,
            })
            .await
            .unwrap();

        let thread_refused = crate::commands::execute(
            &scope.space.context(),
            &member,
            &member_session,
            Id::new(),
            CommandCall::ThreadArchive {
                chat: scope.group,
                thread: task_root,
                archived: true,
            },
        )
        .await
        .map(|_| ())
        .unwrap_err();
        assert_eq!(thread_refused.code(), ErrorCode::Forbidden);
        let task_refused = crate::commands::execute(
            &scope.space.context(),
            &member,
            &member_session,
            Id::new(),
            CommandCall::TaskArchive {
                task,
                archived: true,
            },
        )
        .await
        .map(|_| ())
        .unwrap_err();
        assert_eq!(task_refused.code(), ErrorCode::Forbidden);
        let plain_refused = crate::commands::execute(
            &scope.space.context(),
            &member,
            &member_session,
            Id::new(),
            CommandCall::ThreadArchive {
                chat: scope.group,
                thread: plain_root,
                archived: true,
            },
        )
        .await
        .map(|_| ())
        .unwrap_err();
        assert_eq!(plain_refused.code(), ErrorCode::Forbidden);

        // A Group manager keeps the authority the read-only owner/initiator lost.
        scope
            .user(CommandCall::ThreadArchive {
                chat: scope.group,
                thread: task_root,
                archived: true,
            })
            .await
            .unwrap();
        scope
            .user(CommandCall::ThreadArchive {
                chat: scope.group,
                thread: task_root,
                archived: false,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unauthorized_task_writes_do_not_disclose_archived_existence() {
        let scope = TaskSpace::open().await;
        let member = crate::identity::Account {
            id: Id::new(),
            ..account(false)
        };
        scope
            .space
            .record(
                Id::new(),
                "seed-task-oracle-member",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(member.id),
                        json!({"display_name": "Linus", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(scope.owner.id),
                        json!({
                            "group": scope.group,
                            "principal": {"kind": "user", "id": member.id},
                            "role": "post",
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let (active_task, _) = create_ready(&scope, Vec::new()).await;
        let (archived_task, _) = create_ready(&scope, Vec::new()).await;
        scope
            .user(CommandCall::TaskComplete {
                task: archived_task,
                summary: Some("done".to_owned()),
            })
            .await
            .unwrap();
        scope
            .user(CommandCall::TaskArchive {
                task: archived_task,
                archived: true,
            })
            .await
            .unwrap();
        let session = crate::identity::Session {
            id: Id::new(),
            kind: "web".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
            channel_kind: None,
        };
        let update = |task| CommandCall::TaskUpdate {
            task,
            title: Some("Denied".to_owned()),
            clear_title: None,
            clear_assignee: None,
            assignee: None,
            tags: None,
            needs: None,
        };
        let active_error = crate::commands::execute(
            &scope.space.context(),
            &member,
            &session,
            Id::new(),
            update(active_task),
        )
        .await
        .map(|_| ())
        .unwrap_err();
        let archived_error = crate::commands::execute(
            &scope.space.context(),
            &member,
            &session,
            Id::new(),
            update(archived_task),
        )
        .await
        .map(|_| ())
        .unwrap_err();
        assert_eq!(active_error.code(), ErrorCode::Forbidden);
        assert_eq!(
            archived_error.code(),
            active_error.code(),
            "an archived Task must not answer differently to an unauthorized writer"
        );

        let run = scope.run_in(scope.group).await;
        let board_run = BoardRun {
            bot: scope.scout,
            run,
            acting: member.id,
        };
        let set_state = crate::commands::set_state_from_bot(
            scope.write(),
            BoardRun { ..board_run },
            scope.group,
            Id::new(),
            false,
            archived_task,
            Some(neha::record::TaskState::Ready),
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            set_state.code(),
            ErrorCode::Forbidden,
            "set_state_from_bot checks ownership before disclosing archive state"
        );
        let settle = crate::commands::settle_from_bot(
            scope.write(),
            BoardRun { ..board_run },
            scope.group,
            archived_task,
            neha::record::TaskState::Failed,
            Some("failed".to_owned()),
        )
        .await
        .unwrap_err();
        assert_eq!(
            settle.code(),
            ErrorCode::Forbidden,
            "settle_from_bot checks ownership before disclosing archive state"
        );
        let complete = crate::commands::complete_from_bot(
            scope.write(),
            BoardRun { ..board_run },
            scope.group,
            archived_task,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            complete.code(),
            ErrorCode::Forbidden,
            "complete_from_bot checks ownership before disclosing archive state"
        );
    }
}

#[tokio::test]
async fn a_task_plan_posts_one_list_card_and_replay_does_not_duplicate_it() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let helper = Some(scope.helper);
    let tasks = vec![planned("a", &[], helper), planned("b", &["a"], helper)];
    let (created, _) = scope
        .plan_titled(run, "plan-card", Some("Launch plan"), tasks.clone())
        .await
        .unwrap();
    assert_eq!(created["card_presented"], json!(true));
    assert!(
        created["note"]
            .as_str()
            .is_some_and(|note| note.contains("do not repeat"))
    );

    let cards = || async {
        scope
            .messages(scope.group)
            .await
            .into_iter()
            .filter(|message| message["card"]["kind"] == json!("task_list"))
            .collect::<Vec<_>>()
    };
    let posted = cards().await;
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0]["card"]["input"]["title"], json!("Launch plan"));
    assert_eq!(posted[0]["card"]["input"]["preserve_order"], json!(true));
    let items = posted[0]["card"]["input"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["kind"], json!("task"));
    assert_eq!(items[0]["title"], json!("Do a"));
    assert_eq!(items[1]["title"], json!("Do b"));
    let hydration = posted[0]["task_status"]["items"].as_array().unwrap();
    assert_eq!(hydration.len(), 2);
    assert_eq!(hydration[0]["title"], json!("Do a"));
    assert_eq!(hydration[0]["group_name"], json!("Launch"));

    let (replayed, _) = scope
        .plan_titled(run, "plan-card", Some("Launch plan"), tasks)
        .await
        .unwrap();
    assert_eq!(replayed, created);
    assert_eq!(cards().await.len(), 1);
}

#[tokio::test]
async fn a_task_plan_replay_with_a_new_action_keeps_one_list_card() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let helper = Some(scope.helper);
    let tasks = vec![planned("a", &[], helper), planned("b", &["a"], helper)];
    let (first, _) = crate::commands::plan_from_bot(
        scope.write(),
        scope.board_run(run),
        scope.group,
        "plan-same-call",
        Id::new(),
        Some("Launch plan".to_owned()),
        tasks.clone(),
    )
    .await
    .unwrap();
    let (second, _) = crate::commands::plan_from_bot(
        scope.write(),
        scope.board_run(run),
        scope.group,
        "plan-same-call",
        Id::new(),
        Some("Launch plan".to_owned()),
        tasks,
    )
    .await
    .unwrap();
    assert_eq!(first, second);
    let list_cards = scope
        .messages(scope.group)
        .await
        .into_iter()
        .filter(|message| message["card"]["kind"] == json!("task_list"))
        .count();
    assert_eq!(
        list_cards, 1,
        "a replay of the same (run, call) with a new action must not post a second list card"
    );
}

#[tokio::test]
async fn a_subagent_task_plan_creates_tasks_without_posting_a_list_card() {
    let scope = TaskSpace::open().await;
    let root = scope.root(scope.group, "Plan the launch").await;
    let (parent, child, subagent) = (Id::new(), Id::new(), Id::new());
    let bot = scope.scout;
    let owner = scope.owner.id;
    let group = scope.group;
    scope
        .space
        .record(
            Id::new(),
            "subagent-plan-run",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": parent, "chat": group, "bot": bot, "command": parent,
                           "message": root, "settles_command": false, "origin": "user"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": parent, "chat": group, "bot": bot, "command": parent,
                           "message": root}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": child, "chat": group, "bot": bot, "command": child,
                           "message": root, "settles_command": false, "origin": "subagent",
                           "subagent_parent": parent, "subagent": subagent,
                           "subagent_title": "Worker"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": child, "chat": group, "bot": bot, "command": child,
                           "message": root, "subagent": subagent}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let helper = Some(scope.helper);
    let tasks = vec![planned("a", &[], helper), planned("b", &["a"], helper)];
    let (created, _) = scope
        .plan_titled(child, "plan-subagent", None, tasks)
        .await
        .unwrap();
    assert!(created.get("card_presented").is_none());
    assert!(created.get("note").is_none());
    let list_cards = scope
        .messages(group)
        .await
        .into_iter()
        .filter(|message| message["card"]["kind"] == json!("task_list"))
        .count();
    assert_eq!(list_cards, 0);
}

#[tokio::test]
async fn a_task_plan_falls_back_to_a_bilingual_title_and_truncates_at_twenty() {
    let scope = TaskSpace::open().await;
    let run = scope.run_in(scope.group).await;
    let helper = Some(scope.helper);
    let many: Vec<PlannedTask> = (0..25)
        .map(|index| planned(&format!("step-{index}"), &[], helper))
        .collect();
    let (created, _) = scope
        .plan_titled(run, "plan-truncated", None, many)
        .await
        .unwrap();
    assert_eq!(created["card_presented"], json!(true));
    let messages = scope.messages(scope.group).await;
    let card = messages
        .iter()
        .find(|message| message["card"]["kind"] == json!("task_list"))
        .expect("plan list card");
    assert_eq!(card["card"]["input"]["title"], json!("Created 25 Tasks"));
    assert_eq!(card["card"]["input"]["items"].as_array().unwrap().len(), 20);
    assert_eq!(card["card"]["input"]["total_count"], json!(25));
    assert_eq!(card["task_status"]["items"].as_array().unwrap().len(), 20);

    let single_run = scope.run_in(scope.group).await;
    let (single, _) = scope
        .plan_titled(
            single_run,
            "plan-single",
            None,
            vec![planned("only", &[], helper)],
        )
        .await
        .unwrap();
    assert!(single.get("card_presented").is_none());
    assert!(single.get("note").is_none());
    let list_cards = scope
        .messages(scope.group)
        .await
        .into_iter()
        .filter(|message| message["card"]["kind"] == json!("task_list"))
        .count();
    assert_eq!(list_cards, 1, "a one-Task plan does not post a list card");
}
