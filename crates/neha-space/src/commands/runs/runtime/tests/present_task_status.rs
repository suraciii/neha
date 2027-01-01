//! Runtime gates for `present_task_status`: limits, Thread/Task binding,
//! wait-card suppression, redaction, and fail-closed staging.

use super::*;

use base64::Engine as _;
use neha::record::{TaskDetailCompletedItem, TaskDetailNextStep, TaskDetailNextStepOwner};
use neha_bot::run::ReasoningRedactor as _;
use neha_computer::ActionStatus;
use neha_loop::SpaceCall;
use neha_loop::run::Runtime as _;
use neha_loop::tools::{PresentTaskStatusCall, PresentTaskStatusListItem};

struct StatusFixture {
    space: TestSpace,
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    run: Id,
    group: Id,
    task1: Id,
    task2: Id,
    private_task: Id,
    root1: Id,
}

impl StatusFixture {
    async fn open() -> Self {
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        {
            let mut state = space.plane.state.write().unwrap();
            state.runs.get_mut(&run).unwrap().origin_attended = true;
        }
        let group = Id::new();
        let stranger = Id::new();
        let private_group = Id::new();
        let root1 = Id::new();
        let root2 = Id::new();
        let root_private = Id::new();
        let task1 = Id::new();
        let task2 = Id::new();
        let private_task = Id::new();
        let by = Author::User(owner);
        let by_stranger = Author::User(stranger);
        space
            .record(
                Id::new(),
                "task-status-fixture",
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        by,
                        json!({"group": group, "owner": owner, "name": "Tasks"}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        by_stranger,
                        json!({"display_name": "Eve", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        by_stranger,
                        json!({"group": private_group, "owner": stranger, "name": "Private"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        by,
                        json!({"group": group, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        by,
                        json!({"message": root1, "chat": group, "text": "First thread"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        by,
                        json!({"message": root2, "chat": group, "text": "Second thread"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        by_stranger,
                        json!({"message": root_private, "chat": private_group,
                               "text": "Private thread"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        by,
                        json!({"task": task1, "group": group, "root_message": root1,
                               "title": "First Task", "owner": owner, "assignee": bot,
                               "tags": [], "needs": [], "state": "in_progress"}),
                    )
                    .at_version(2),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        by_stranger,
                        json!({"task": private_task, "group": private_group,
                               "root_message": root_private, "title": "Private Task",
                               "owner": stranger, "tags": [], "needs": [],
                               "state": "ready"}),
                    )
                    .at_version(2),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        by,
                        json!({"task": task2, "group": group, "root_message": root2,
                               "title": "Second Task", "owner": owner, "assignee": bot,
                               "tags": [], "needs": [], "state": "ready"}),
                    )
                    .at_version(2),
                ],
                json!({}),
            )
            .await;
        Self {
            space,
            owner,
            computer,
            bot,
            chat,
            run,
            group,
            task1,
            task2,
            private_task,
            root1,
        }
    }

    fn chat_runtime<'a>(
        &'a self,
        groups: &'a GroupLocks,
        inner: Arc<RunRuntime>,
    ) -> RedactingRuntime<'a> {
        let mut rt = runtime(
            &self.space,
            (self.owner, self.computer, self.bot, self.chat, self.run),
            inner,
            groups,
        );
        rt.plane = Some(&self.space.plane);
        rt
    }

    fn thread_runtime<'a>(
        &'a self,
        groups: &'a GroupLocks,
        inner: Arc<RunRuntime>,
    ) -> RedactingRuntime<'a> {
        {
            let mut state = self.space.plane.state.write().unwrap();
            let run = state.runs.get_mut(&self.run).unwrap();
            run.chat = self.group;
            run.thread_id = Some(self.root1);
            run.message = self.root1;
            run.origin_attended = true;
        }
        let mut rt = runtime(
            &self.space,
            (self.owner, self.computer, self.bot, self.group, self.run),
            inner,
            groups,
        );
        rt.plane = Some(&self.space.plane);
        rt
    }

    async fn set_state(&self, task: Id, state: &str, reason: Option<&str>) {
        let mut data = json!({"task": task, "state": state, "by": self.owner});
        if let Some(reason) = reason {
            data["reason"] = json!(reason);
        }
        self.space
            .record(
                Id::new(),
                &format!("task-status-state:{task}:{state}"),
                vec![EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::User(self.owner),
                    data,
                )],
                json!({}),
            )
            .await;
    }
}

fn remote_inner(fixture: &StatusFixture) -> Arc<RunRuntime> {
    remote_runtime(
        fixture.computer,
        fixture.bot,
        neha_computer::channel::CHANNEL_VERSION,
    )
    .0
}

fn list_call(title: &str, items: Vec<PresentTaskStatusListItem>) -> PresentTaskStatusCall {
    PresentTaskStatusCall::List {
        title: title.to_owned(),
        items,
        preserve_order: false,
        total_count: None,
        summary_bar: false,
    }
}

fn task_item(task: Id) -> PresentTaskStatusListItem {
    PresentTaskStatusListItem {
        task: Some(task),
        thread: None,
        group: None,
        note: None,
    }
}

fn completed(text: &str) -> TaskDetailCompletedItem {
    TaskDetailCompletedItem {
        text: text.to_owned(),
        link: None,
    }
}

fn step(owner: TaskDetailNextStepOwner, text: &str) -> TaskDetailNextStep {
    TaskDetailNextStep {
        owner,
        text: text.to_owned(),
        link: None,
    }
}

#[tokio::test]
async fn present_task_status_stages_valid_cards_enforces_run_limits_and_refuses_subagents() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));

    let ref_action = Id::new();
    let answer = rt
        .serve_on(
            None,
            ref_action,
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Ref {
                task: fixture.task1,
            }),
        )
        .await
        .unwrap();
    assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
    let receipt: Value = serde_json::from_str(&answer.output.text).unwrap();
    assert_eq!(receipt["presented"], json!(true));
    assert_eq!(receipt["kind"], json!("task_ref"));
    assert!(
        receipt["note"]
            .as_str()
            .is_some_and(|note| note.contains("Do not repeat"))
    );
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let staged = &cards[&ref_action][0].data["card"];
        assert_eq!(staged["kind"], json!("task_ref"));
        assert_eq!(staged["input"]["task"], json!(fixture.task1));
        assert_eq!(staged["input"]["title"], json!("First Task"));
    }

    let list_action = Id::new();
    let list = PresentTaskStatusCall::List {
        title: "Two tasks".to_owned(),
        items: vec![
            PresentTaskStatusListItem {
                task: Some(fixture.task1),
                thread: None,
                group: None,
                note: Some("Waiting on review".to_owned()),
            },
            task_item(fixture.task2),
        ],
        preserve_order: true,
        total_count: Some(7),
        summary_bar: false,
    };
    let answer = rt
        .serve_on(None, list_action, SpaceCall::PresentTaskStatus(list))
        .await
        .unwrap();
    assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let input = &cards[&list_action][0].data["card"]["input"];
        assert_eq!(input["title"], json!("Two tasks"));
        assert_eq!(input["preserve_order"], json!(true));
        assert_eq!(input["total_count"], json!(7));
        assert_eq!(input["items"].as_array().unwrap().len(), 2);
        assert_eq!(input["items"][0]["note"], json!("Waiting on review"));
        assert!(input.get("summary_bar").is_none());
    }

    let over_budget = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(list_call(
                "Third",
                vec![task_item(fixture.task1), task_item(fixture.task2)],
            )),
        )
        .await
        .unwrap();
    assert_eq!(over_budget.status, ActionStatus::Failed);
    assert!(
        over_budget
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("at most two Task Status Cards")
    );

    // A Subagent is refused before staging anything.
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        state.runs.get_mut(&fixture.run).unwrap().subagent = Some(Id::new());
    }
    let subagent = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Ref {
                task: fixture.task1,
            }),
        )
        .await
        .unwrap();
    assert_eq!(subagent.status, ActionStatus::Failed);
    assert!(
        subagent
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Subagent")
    );
}

#[tokio::test]
async fn present_task_status_refuses_self_ref_wait_cards_single_items_and_duplicate_lists() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();

    // A ref to the Task bound to the current Thread is self-referential.
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let answer = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Ref {
                    task: fixture.task1,
                }),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Failed);
        assert!(
            answer
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("already in this Task's Thread")
        );
    }

    // An active native wait in the target Thread refuses both ref and detail.
    let fixture = StatusFixture::open().await;
    let wait_run = Id::new();
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        let mut wait = state.runs.get(&fixture.run).unwrap().clone();
        wait.id = wait_run;
        wait.chat = fixture.group;
        wait.thread_id = Some(fixture.root1);
        wait.message = fixture.root1;
        wait.status = RunStatus::Waiting;
        wait.approval = Some(Id::new());
        wait.question = None;
        wait.vault_request = None;
        wait.waiting = None;
        wait.quiet = false;
        state.runs.insert(wait_run, wait);
    }
    {
        let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
        let answer = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Ref {
                    task: fixture.task1,
                }),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Failed);
        assert!(
            answer
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("active interactive wait card")
        );
    }
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let answer = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Failed);
        assert!(
            answer
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("active wait card")
        );
    }

    // Detail requires a bound Task Thread, at least two facts, and a simple
    // duplicate-only list collapses below two distinct items.
    let fixture = StatusFixture::open().await;
    {
        let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
        let detail_outside = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(detail_outside.status, ActionStatus::Failed);
        assert!(
            detail_outside
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("bound to a Task")
        );
        let duplicate = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(list_call(
                    "Duplicates",
                    vec![task_item(fixture.task1), task_item(fixture.task1)],
                )),
            )
            .await
            .unwrap();
        assert_eq!(duplicate.status, ActionStatus::Failed);
        assert!(
            duplicate
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("at least two distinct readable items")
        );
    }
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let single = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("Only one")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(single.status, ActionStatus::Failed);
        assert!(
            single
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("single simple item")
        );
    }
}

#[tokio::test]
async fn present_task_status_enforces_detail_limits_and_state_dependent_shapes() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));

    let first = Id::new();
    let answer = rt
        .serve_on(
            None,
            first,
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: None,
                completed: vec![completed("Fact one"), completed("Fact two")],
                next_steps: vec![step(TaskDetailNextStepOwner::Bot, "Continue")],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
    let receipt: Value = serde_json::from_str(&answer.output.text).unwrap();
    assert_eq!(receipt["kind"], json!("task_detail"));
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let input = &cards[&first][0].data["card"]["input"];
        assert_eq!(input["task"], json!(fixture.task1));
        assert_eq!(input["state"], json!("in_progress"));
        assert_eq!(input["completed"].as_array().unwrap().len(), 2);
        assert_eq!(input["next_steps"][0]["owner"], json!("bot"));
    }

    let second = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: None,
                completed: vec![completed("Third"), completed("Fourth")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(second.status, ActionStatus::Failed);
    assert!(
        second
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("at most one Task Status Card detail")
    );

    // Completed Tasks drop next steps/failure; failed Tasks fall back to the
    // authoritative state_reason; blocked Tasks refuse Bot next steps.
    fixture
        .set_state(fixture.task1, "failed", Some("Live failure reason"))
        .await;
    let failed_fallback = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: None,
                completed: vec![completed("One"), completed("Two")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        failed_fallback.status,
        ActionStatus::Failed,
        "detail limit already reached"
    );

    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    fixture
        .set_state(fixture.task1, "failed", Some("Live failure reason"))
        .await;
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let answer = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let input = &cards.values().next().unwrap()[0].data["card"]["input"];
        assert_eq!(input["state"], json!("failed"));
        assert_eq!(input["failure"]["reason"], json!("Live failure reason"));
    }

    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    fixture.set_state(fixture.task1, "blocked", None).await;
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let bot_step = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One")],
                    next_steps: vec![step(TaskDetailNextStepOwner::Bot, "Keep going")],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(bot_step.status, ActionStatus::Failed);
        assert!(
            bot_step
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("blocked Task cannot carry a Bot next step")
        );
        let user_step = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One")],
                    next_steps: vec![step(TaskDetailNextStepOwner::User, "Approve")],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(user_step.status, ActionStatus::Succeeded, "{user_step:?}");
    }

    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    fixture.set_state(fixture.task1, "completed", None).await;
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let with_steps = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![step(TaskDetailNextStepOwner::User, "More")],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(with_steps.status, ActionStatus::Failed);
        assert!(
            with_steps
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("completed Task cannot carry next steps")
        );
        let clean = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(clean.status, ActionStatus::Succeeded, "{clean:?}");
    }
}

#[tokio::test]
async fn present_task_status_scrubs_secrets_and_fails_closed_on_smuggling() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let secret = "sk-task-status-secret-456";
    let _entry =
        save_environment_credential(&fixture.space, fixture.owner, "task-key", secret).await;
    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));

    let scrubbed_action = Id::new();
    let answer = rt
        .serve_on(
            None,
            scrubbed_action,
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::List {
                title: format!("Leak {secret}"),
                items: vec![
                    PresentTaskStatusListItem {
                        task: Some(fixture.task1),
                        thread: None,
                        group: None,
                        note: Some(format!("Key {secret}")),
                    },
                    task_item(fixture.task2),
                ],
                preserve_order: false,
                total_count: None,
                summary_bar: false,
            }),
        )
        .await
        .unwrap();
    assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let serialized = cards[&scrubbed_action][0].data["card"].to_string();
        assert!(!serialized.contains(secret), "{serialized}");
        assert!(serialized.contains("[redacted]"), "{serialized}");
    }

    let smuggled = base64::engine::general_purpose::STANDARD.encode(secret);
    let refused = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::List {
                title: format!("Leak {smuggled}"),
                items: vec![task_item(fixture.task1), task_item(fixture.task2)],
                preserve_order: false,
                total_count: None,
                summary_bar: false,
            }),
        )
        .await
        .unwrap();
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("credential")
    );
    assert_eq!(rt.log.as_ref().unwrap().cards.lock().unwrap().len(), 1);

    let redactor = super::super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &fixture.space.plane.state,
        fixture.space.plane.store.backend(),
        Some(&fixture.space.plane.secrets),
        fixture.computer,
        fixture.bot,
        fixture.owner,
        fixture.run,
    );
    let raw_args = json!({
        "mode": "list",
        "title": format!("Leak {secret}"),
        "items": [{"task": fixture.task1}, {"task": fixture.task2}]
    });
    let scrubbed = redactor.scrub_present_task_status(&raw_args).await;
    let scrubbed_str = scrubbed.to_string();
    assert!(!scrubbed_str.contains(secret), "{scrubbed_str}");
    assert!(scrubbed_str.contains("[redacted]"), "{scrubbed_str}");
    let smuggled_args = json!({
        "mode": "list",
        "title": format!("Leak {smuggled}"),
        "items": [{"task": fixture.task1}, {"task": fixture.task2}]
    });
    assert_eq!(
        redactor.scrub_present_task_status(&smuggled_args).await,
        json!({"redacted": true})
    );
}

#[tokio::test]
async fn present_task_status_detail_autofills_failed_reason_and_accepts_root_anchored_runs() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    fixture
        .set_state(fixture.task1, "failed", Some("Live failure reason"))
        .await;
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let answer = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let input = &cards.values().next().unwrap()[0].data["card"]["input"];
        assert_eq!(input["state"], json!("failed"));
        assert_eq!(input["failure"]["reason"], json!("Live failure reason"));
    }

    // A Run anchored at the Task Thread root has no separate thread_id, but
    // still belongs to the bound Task Thread for mode=detail.
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        fixture
            .space
            .plane
            .state
            .write()
            .unwrap()
            .runs
            .get_mut(&fixture.run)
            .unwrap()
            .thread_id = None;
        let answer = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
    }

    // A failed Task with neither an explicit failure_reason nor state_reason
    // is refused with the failure-reason guidance.
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    fixture.set_state(fixture.task1, "failed", None).await;
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let answer = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Failed);
        assert!(
            answer
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("needs a failure reason")
        );
    }
}

#[tokio::test]
async fn present_task_status_hides_task_existence_behind_one_opaque_error() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
    let missing_task = Id::new();

    let missing_ref = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Ref { task: missing_task }),
        )
        .await
        .unwrap();
    let private_ref = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Ref {
                task: fixture.private_task,
            }),
        )
        .await
        .unwrap();
    assert_eq!(missing_ref.status, ActionStatus::Failed);
    assert_eq!(private_ref.status, ActionStatus::Failed);
    assert_eq!(missing_ref.error, private_ref.error);
    assert_eq!(missing_ref.error.as_deref(), Some("no such readable Task"));

    let list_missing = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(list_call(
                "Missing",
                vec![task_item(missing_task), task_item(fixture.task1)],
            )),
        )
        .await
        .unwrap();
    let list_private = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(list_call(
                "Private",
                vec![task_item(fixture.private_task), task_item(fixture.task1)],
            )),
        )
        .await
        .unwrap();
    let list_group_mismatch = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(list_call(
                "Mismatch",
                vec![
                    PresentTaskStatusListItem {
                        task: Some(fixture.private_task),
                        thread: None,
                        group: Some(fixture.group),
                        note: None,
                    },
                    task_item(fixture.task1),
                ],
            )),
        )
        .await
        .unwrap();
    for answer in [&list_missing, &list_private, &list_group_mismatch] {
        assert_eq!(answer.status, ActionStatus::Failed);
        assert_eq!(
            answer.error.as_deref(),
            Some("a listed Task does not exist or is not readable")
        );
    }
}

#[tokio::test]
async fn present_task_status_auto_promotes_bound_threads_records_note_state_and_keeps_failed_calls_free()
 {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));

    // Failed attempts never consume the per-Run Card quota.
    let failed = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(list_call(
                "Duplicates",
                vec![task_item(fixture.task1), task_item(fixture.task1)],
            )),
        )
        .await
        .unwrap();
    assert_eq!(failed.status, ActionStatus::Failed);

    let promoted_action = Id::new();
    let promoted = rt
        .serve_on(
            None,
            promoted_action,
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::List {
                title: "Auto".to_owned(),
                items: vec![
                    PresentTaskStatusListItem {
                        task: None,
                        thread: Some(fixture.root1),
                        group: Some(fixture.group),
                        note: Some("Waiting on review".to_owned()),
                    },
                    task_item(fixture.task2),
                ],
                preserve_order: false,
                total_count: None,
                summary_bar: false,
            }),
        )
        .await
        .unwrap();
    assert_eq!(promoted.status, ActionStatus::Succeeded, "{promoted:?}");
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let items = cards[&promoted_action][0].data["card"]["input"]["items"]
            .as_array()
            .unwrap();
        assert_eq!(items[0]["kind"], json!("task"));
        assert_eq!(items[0]["task"], json!(fixture.task1));
        assert_eq!(items[0]["state"], json!("in_progress"));
        assert_eq!(items[0]["note_state"], json!("in_progress"));
        assert_eq!(items[1]["kind"], json!("task"));
        assert!(
            items[1].get("note_state").is_none(),
            "a task without a note carries no note_state"
        );
    }

    let ref_card = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Ref {
                task: fixture.task1,
            }),
        )
        .await
        .unwrap();
    assert_eq!(ref_card.status, ActionStatus::Succeeded, "{ref_card:?}");
    let over_budget = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(list_call(
                "Two",
                vec![task_item(fixture.task1), task_item(fixture.task2)],
            )),
        )
        .await
        .unwrap();
    assert_eq!(over_budget.status, ActionStatus::Failed);
    assert!(
        over_budget
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("at most two Task Status Cards")
    );
}

#[tokio::test]
async fn present_task_status_counts_recorded_detail_cards_after_a_reload() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let message = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "present-task-status-recorded-detail",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(fixture.bot),
                    json!({
                        "message": message,
                        "chat": fixture.group,
                        "reply_to": fixture.root1,
                        "text": "",
                        "run": fixture.run,
                        "card": {
                            "kind": "task_detail",
                            "input": {
                                "task": fixture.task1,
                                "group": fixture.group,
                                "thread": fixture.root1,
                                "state": "in_progress",
                                "completed": [{"text": "One"}, {"text": "Two"}],
                                "next_steps": [],
                            },
                        },
                    }),
                )
                .acting(fixture.owner),
            ],
            json!({}),
        )
        .await;
    let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
    let answer = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: None,
                completed: vec![completed("Third"), completed("Fourth")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(answer.status, ActionStatus::Failed, "{answer:?}");
    assert!(
        answer
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("at most one Task Status Card detail")
    );
}

#[tokio::test]
async fn present_task_status_detail_in_a_1_1_chat_uses_a_readable_task_and_fails_closed() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();

    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
    let action = Id::new();
    let answer = rt
        .serve_on(
            None,
            action,
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: Some(fixture.task1),
                completed: vec![completed("One")],
                next_steps: vec![step(TaskDetailNextStepOwner::User, "Decide")],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        let input = &cards[&action][0].data["card"]["input"];
        assert_eq!(input["task"], json!(fixture.task1));
        assert_eq!(input["group"], json!(fixture.group));
        assert_eq!(input["thread"], json!(fixture.root1));
        assert_eq!(input["state"], json!("in_progress"));
        assert_eq!(input["completed"][0]["text"], json!("One"));
        assert_eq!(input["next_steps"][0]["text"], json!("Decide"));
    }

    // Missing and unreadable Tasks share one opaque error.
    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
    let missing = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: Some(Id::new()),
                completed: vec![completed("One"), completed("Two")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    let private = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: Some(fixture.private_task),
                completed: vec![completed("One"), completed("Two")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(missing.status, ActionStatus::Failed);
    assert_eq!(private.status, ActionStatus::Failed);
    assert_eq!(missing.error, private.error);
    assert_eq!(missing.error.as_deref(), Some("no such readable Task"));

    // Outside a bound Task Thread, task is required.
    let no_task = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: None,
                completed: vec![completed("One"), completed("Two")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(no_task.status, ActionStatus::Failed);
    assert!(
        no_task
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("bound to a Task")
    );

    // Only the five closed Task states are accepted.
    let ready = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: Some(fixture.task2),
                completed: vec![completed("One"), completed("Two")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(ready.status, ActionStatus::Failed);
    assert!(
        ready
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("mode=detail requires a Task in progress, blocked, failed, or completed")
    );

    // Own-thread detail still resolves the bound Task with or without task.
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let named = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: Some(fixture.task1),
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(named.status, ActionStatus::Succeeded, "{named:?}");
    }
    {
        let rt = fixture.thread_runtime(&groups, remote_inner(&fixture));
        let unnamed = rt
            .serve_on(
                None,
                Id::new(),
                SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                    task: None,
                    completed: vec![completed("One"), completed("Two")],
                    next_steps: vec![],
                    failure_reason: None,
                    failure_link: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(unnamed.status, ActionStatus::Succeeded, "{unnamed:?}");
    }

    // A pending native wait in the target Task's Thread refuses detail even
    // when the Task is presented from a 1:1 Chat.
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let wait_run = Id::new();
    {
        let mut state = fixture.space.plane.state.write().unwrap();
        let mut wait = state.runs.get(&fixture.run).unwrap().clone();
        wait.id = wait_run;
        wait.chat = fixture.group;
        wait.thread_id = Some(fixture.root1);
        wait.message = fixture.root1;
        wait.status = RunStatus::Waiting;
        wait.approval = Some(Id::new());
        wait.question = None;
        wait.vault_request = None;
        wait.waiting = None;
        wait.quiet = false;
        state.runs.insert(wait_run, wait);
    }
    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
    let waiting = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::Detail {
                task: Some(fixture.task1),
                completed: vec![completed("One"), completed("Two")],
                next_steps: vec![],
                failure_reason: None,
                failure_link: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(waiting.status, ActionStatus::Failed);
    assert!(
        waiting
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("active wait card")
    );
}

#[tokio::test]
async fn present_task_status_persists_list_summary_bar_only_when_true() {
    let fixture = StatusFixture::open().await;
    let groups = GroupLocks::default();
    let items = || vec![task_item(fixture.task1), task_item(fixture.task2)];

    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
    let enabled_action = Id::new();
    let enabled = rt
        .serve_on(
            None,
            enabled_action,
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::List {
                title: "Daily".to_owned(),
                items: items(),
                preserve_order: false,
                total_count: None,
                summary_bar: true,
            }),
        )
        .await
        .unwrap();
    assert_eq!(enabled.status, ActionStatus::Succeeded, "{enabled:?}");
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        assert_eq!(
            cards[&enabled_action][0].data["card"]["input"]["summary_bar"],
            json!(true)
        );
    }

    let rt = fixture.chat_runtime(&groups, remote_inner(&fixture));
    let default_action = Id::new();
    let default = rt
        .serve_on(
            None,
            default_action,
            SpaceCall::PresentTaskStatus(PresentTaskStatusCall::List {
                title: "Daily".to_owned(),
                items: items(),
                preserve_order: false,
                total_count: None,
                summary_bar: false,
            }),
        )
        .await
        .unwrap();
    assert_eq!(default.status, ActionStatus::Succeeded, "{default:?}");
    {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        assert!(
            cards[&default_action][0].data["card"]["input"]
                .get("summary_bar")
                .is_none()
        );
    }
}
