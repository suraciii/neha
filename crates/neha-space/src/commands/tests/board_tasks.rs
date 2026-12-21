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
            "Draft the copy".to_owned(),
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
        crate::commands::plan_from_bot(self.write(), self.board_run(run), self.group, call, tasks)
            .await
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
        text: format!("Do {key}"),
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
        assignee,
        tags: Vec::new(),
        needs: Vec::new(),
    };
    invalid(&scope.user(promote(None)).await.unwrap_err());
    invalid(
        &scope
            .user(CommandCall::TaskCreate {
                group: scope.group,
                text: "Write the brief".to_owned(),
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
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
            text: "Pick me up".to_owned(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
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
                text: "Write the brief".to_owned(),
                assignee: Some(scope.helper),
                tags: Vec::new(),
                needs: Vec::new(),
            })
            .await
            .unwrap();
        let cleared = scope
            .user(CommandCall::TaskUpdate {
                task: serde_json::from_value(created["task"].clone()).unwrap(),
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
            text: "Elsewhere".to_owned(),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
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
            text: "Drop me".to_owned(),
            assignee: helper,
            tags: Vec::new(),
            needs: Vec::new(),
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

fn done_id_string(id: Id) -> String {
    id.to_string()
}
