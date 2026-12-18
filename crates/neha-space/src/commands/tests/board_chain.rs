//! Board Task claim chains driven through the record, for the questions Hot
//! state, the SQL projection, and a replay have to agree on.

use super::super::*;
use super::test_support::*;
use crate::state::{RunStatus, TaskView};
use crate::store::Projection as _;

/// One Group Thread that holds a Board Task and the Bot that works it.
struct ClaimSpace {
    space: TestSpace,
    owner: Id,
    bot: Id,
    group: Id,
    root: Id,
    task: Id,
    /// The Run that opened the claim.
    parent: Id,
    /// How many batches the fixture recorded.
    steps: usize,
}

impl ClaimSpace {
    /// Opens a Space whose Task is claimed by a running `parent`.
    async fn open() -> Self {
        let space = TestSpace::open().await;
        let (owner, bot, group, root, task, parent, computer, chat) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let mut scope = Self {
            space,
            owner,
            bot,
            group,
            root,
            task,
            parent,
            steps: 0,
        };
        scope
            .record(
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "hosted",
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
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Claims"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": group, "text": "thread root"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({
                            "task": task,
                            "group": group,
                            "root_message": root,
                            "owner": owner,
                            "state": "ready",
                            "tags": [],
                            "needs": [],
                        }),
                    ),
                    scope.queued(parent, "board_task", None, None),
                    scope.started(parent, None),
                    scope.claimed(parent),
                ],
                "claim",
            )
            .await;
        scope
    }

    /// Records one batch through the commit reactor.
    async fn record(&mut self, drafts: Vec<EventDraft>, step: &str) {
        self.steps += 1;
        self.space
            .record(
                Id::new(),
                &format!("claim:{step}:{}", self.steps),
                drafts,
                json!({}),
            )
            .await;
    }

    /// `neha.run.queued` for one Run of the Task's Thread.
    fn queued(
        &self,
        run: Id,
        origin: &str,
        parent: Option<Id>,
        subagent: Option<(Id, &str)>,
    ) -> EventDraft {
        let mut data = json!({
            "run": run,
            "chat": self.group,
            "bot": self.bot,
            "command": run,
            "message": self.root,
            "settles_command": false,
            "origin": origin,
        });
        if let Some(parent) = parent {
            data["subagent_parent"] = json!(parent);
        }
        if let Some((subagent, title)) = subagent {
            data["subagent"] = json!(subagent);
            data["subagent_title"] = json!(title);
        }
        EventDraft::new(EventKind::RunQueued, Author::Bot(self.bot), data).acting(self.owner)
    }

    /// `neha.run.started` for one Run of the Task's Thread.
    fn started(&self, run: Id, subagent: Option<Id>) -> EventDraft {
        let mut data = json!({
            "run": run,
            "chat": self.group,
            "bot": self.bot,
            "command": run,
            "message": self.root,
        });
        if let Some(subagent) = subagent {
            data["subagent"] = json!(subagent);
        }
        EventDraft::new(EventKind::RunStarted, Author::Bot(self.bot), data).acting(self.owner)
    }

    /// `neha.run.finished` for one Run, as this version writes it: the raw
    /// `subagents_pending` field is present, so the reducer's historical
    /// fallback leaves the Task to the reactor's decision.
    fn finished(&self, run: Id, status: RunStatus) -> EventDraft {
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(self.bot),
            json!({"run": run, "status": status, "subagents_pending": false}),
        )
        .acting(self.owner)
    }

    /// `neha.action.started` for one Action of `run` that never finished.
    fn action_started(&self, run: Id, action: Id) -> EventDraft {
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(self.bot),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "shell",
                "arguments": {"command": "printf x"},
            }),
        )
        .acting(self.owner)
    }

    /// `neha.task.state_changed` binding the Task to `run`.
    fn claimed(&self, run: Id) -> EventDraft {
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::Bot(self.bot),
            json!({
                "task": self.task,
                "state": "claimed",
                "run": run,
                "bot": self.bot,
                "by": self.owner,
            }),
        )
        .acting(self.owner)
    }

    /// A Bot's takeover request: a human wait on `run`.
    fn asks_the_person(&self, run: Id, request: Id) -> EventDraft {
        EventDraft::new(
            EventKind::RunWaiting,
            Author::Bot(self.bot),
            json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
                "request": request,
            }),
        )
        .acting(self.owner)
    }

    /// The acting User's Not now, which releases the wait `request` opened.
    fn releases(&self, run: Id, request: Id) -> EventDraft {
        EventDraft::new(
            EventKind::RunWaiting,
            Author::User(self.owner),
            json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
                "request": request,
                "answer": "not_now",
            }),
        )
        .acting(self.owner)
    }

    /// The Task as the SQL projection and a replay of the record hold it,
    /// while verifying Hot `state.tasks` stays evicted.
    async fn task_everywhere(&self) -> (TaskView, TaskView, TaskView) {
        assert!(
            self.space.plane.state.read().unwrap().tasks.is_empty(),
            "Hot state.tasks stays evicted under schema 50"
        );
        let sql = self
            .space
            .plane
            .store
            .reader()
            .task_by_id(self.task)
            .await
            .unwrap()
            .expect("the projection holds the Task");
        let hot = sql.clone();
        let mut replayed = State::default();
        for event in self
            .space
            .plane
            .store
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
        {
            replayed.apply(&event).unwrap();
        }
        let replayed = replayed.tasks[&self.task].clone();
        (hot, sql, replayed)
    }

    /// The `neha.task.state_changed` events of the Task, in record order.
    async fn transitions(&self) -> Vec<Event> {
        self.space
            .plane
            .store
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .into_iter()
            .filter(|event| {
                event.kind == EventKind::TaskStateChanged && event.data["task"] == json!(self.task)
            })
            .collect()
    }

    /// Whether one Run left Hot state.
    fn evicted(&self, run: Id) -> bool {
        !self
            .space
            .plane
            .state
            .read()
            .unwrap()
            .runs
            .contains_key(&run)
    }
}

/// Drives a claim to its second delivery Run: the parent ends with children
/// still working, the first delivery continues it and ends, and the second
/// delivery takes the binding. Returns the fixture, the two delivery Runs, the
/// child that keeps working, and the child whose result is still undelivered.
async fn second_delivery() -> (ClaimSpace, Id, Id, Id, Id) {
    let mut scope = ClaimSpace::open().await;
    let (first_child, working_child, first, second) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (first_subagent, working_subagent) = (Id::new(), Id::new());
    scope
        .record(
            vec![
                scope.queued(
                    first_child,
                    "subagent",
                    Some(scope.parent),
                    Some((first_subagent, "First")),
                ),
                scope.started(first_child, Some(first_subagent)),
                scope.queued(
                    working_child,
                    "subagent",
                    Some(scope.parent),
                    Some((working_subagent, "Working")),
                ),
                scope.started(working_child, Some(working_subagent)),
                scope.finished(first_child, RunStatus::Succeeded),
            ],
            "children",
        )
        .await;
    // The parent ends while one child still works and the other's result is
    // undelivered: the Task keeps its claim, and the record evicts both.
    scope
        .record(
            vec![scope.finished(scope.parent, RunStatus::Succeeded)],
            "parent-end",
        )
        .await;
    assert!(scope.evicted(scope.parent) && scope.evicted(first_child));
    // The first delivery continues the parent, then ends with a result still
    // undelivered; the second continues the first.
    scope
        .record(
            vec![
                scope.queued(first, "subagent_delivery", Some(scope.parent), None),
                scope.started(first, None),
            ],
            "first-delivery",
        )
        .await;
    scope
        .record(
            vec![scope.finished(first, RunStatus::Succeeded)],
            "first-delivery-end",
        )
        .await;
    assert!(scope.evicted(first));
    scope
        .record(
            vec![
                scope.queued(second, "subagent_delivery", Some(first), None),
                scope.started(second, None),
            ],
            "second-delivery",
        )
        .await;
    let (hot, sql, replayed) = scope.task_everywhere().await;
    for (where_, task) in [("hot", &hot), ("sql", &sql), ("replay", &replayed)] {
        assert_eq!(task.state, neha::record::TaskState::Claimed, "{where_}");
        assert_eq!(task.active_run, Some(second), "{where_}");
    }
    (scope, first, second, working_child, first_child)
}

#[tokio::test]
async fn a_release_that_leaves_a_child_waiting_keeps_the_task_blocked_everywhere() {
    let (mut scope, _first, second, working_child, _delivered) = second_delivery().await;
    // The child of the evicted parent asks, then the binding asks.
    let (child_request, binding_request) = (Id::new(), Id::new());
    scope
        .record(
            vec![scope.asks_the_person(working_child, child_request)],
            "child-asks",
        )
        .await;
    scope
        .record(
            vec![scope.asks_the_person(second, binding_request)],
            "binding-asks",
        )
        .await;
    let (hot, _, replayed) = scope.task_everywhere().await;
    assert_eq!(hot.state, neha::record::TaskState::Blocked);
    assert_eq!(replayed.state, neha::record::TaskState::Blocked);

    // The binding's own wait is released while the child of the evicted
    // parent still waits: the Task stays blocked.
    scope
        .record(
            vec![scope.releases(second, binding_request)],
            "binding-released",
        )
        .await;
    assert!(
        scope.evicted(scope.parent),
        "the child's parent left Hot state"
    );
    let (hot, sql, replayed) = scope.task_everywhere().await;
    for (where_, task) in [("Hot", &hot), ("SQL", &sql), ("replay", &replayed)] {
        assert_eq!(
            task.state,
            neha::record::TaskState::Blocked,
            "{where_} keeps the Task blocked while the child still waits"
        );
        assert_eq!(task.active_run, Some(second), "{where_} keeps the binding");
    }
    assert_eq!(hot.changed_seq, replayed.changed_seq);
    assert_eq!(sql.changed_seq, replayed.changed_seq);

    // The reactor's answer is in the record, after the release it answers.
    let events = scope
        .space
        .plane
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    let release = events
        .iter()
        .position(|event| {
            event.kind == EventKind::RunWaiting && event.data["answer"] == json!("not_now")
        })
        .expect("the release");
    let hold = &events[release + 1];
    assert_eq!(hold.kind, EventKind::TaskStateChanged);
    assert_eq!(hold.data["state"], json!("blocked"));
    assert_eq!(hold.data["run"], json!(second));
    assert_eq!(
        hold.command, events[release].command,
        "the hold commits with the release it answers"
    );
}

#[tokio::test]
async fn the_last_released_wait_reclaims_the_task_without_a_hold() {
    let (mut scope, _first, second, working_child, _delivered) = second_delivery().await;
    let (child_request, binding_request) = (Id::new(), Id::new());
    scope
        .record(
            vec![scope.asks_the_person(working_child, child_request)],
            "child-asks",
        )
        .await;
    scope
        .record(
            vec![scope.asks_the_person(second, binding_request)],
            "binding-asks",
        )
        .await;
    scope
        .record(
            vec![scope.releases(second, binding_request)],
            "binding-released",
        )
        .await;
    // No participant waits any more: the Task is claimed back, once.
    scope
        .record(
            vec![scope.releases(working_child, child_request)],
            "child-released",
        )
        .await;
    let (hot, sql, replayed) = scope.task_everywhere().await;
    for task in [&hot, &sql, &replayed] {
        assert_eq!(task.state, neha::record::TaskState::Claimed);
        assert_eq!(task.active_run, Some(second));
    }
    let states: Vec<Value> = scope
        .transitions()
        .await
        .iter()
        .map(|event| event.data["state"].clone())
        .collect();
    assert_eq!(
        states,
        vec![
            json!("claimed"),
            json!("claimed"),
            json!("claimed"),
            json!("blocked"),
            json!("blocked"),
            json!("claimed")
        ],
        "one block, one hold, one reclaim: {states:?}"
    );
}

#[test]
fn the_last_delivery_the_budget_allows_still_reads_its_results_and_settles_the_task() {
    let (owner, bot, group, root, task_id, parent, computer, chat) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let mut state = State::default();
    let mut seq = 0i64;
    let user = Author::User(owner);
    let bot_author = Author::Bot(bot);
    macro_rules! apply {
        ($state:expr, $kind:expr, $author:expr, $acting:expr, $data:expr) => {{
            seq += 1;
            $state
                .apply(&event($kind, $author, $acting, $data, seq))
                .expect("the event applies");
        }};
    }
    macro_rules! queued {
        ($state:expr, $run:expr, $origin:expr, $parent:expr) => {{
            let run: Id = $run;
            let mut data = json!({
                "run": run,
                "chat": group,
                "bot": bot,
                "command": run,
                "message": root,
                "settles_command": false,
                "origin": $origin,
            });
            if let Some(parent) = $parent {
                data["subagent_parent"] = json!(parent);
            }
            apply!($state, EventKind::RunQueued, bot_author, Some(owner), data);
            apply!(
                $state,
                EventKind::RunStarted,
                bot_author,
                Some(owner),
                json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "command": run,
                    "message": root,
                })
            );
        }};
    }
    macro_rules! finished {
        ($state:expr, $run:expr) => {
            apply!(
                $state,
                EventKind::RunFinished,
                bot_author,
                Some(owner),
                json!({"run": $run, "status": "succeeded", "subagents_pending": false})
            )
        };
    }

    apply!(
        &mut state,
        EventKind::UserJoined,
        user,
        None,
        json!({"display_name": "Ada", "is_admin": true})
    );
    apply!(
        &mut state,
        EventKind::ComputerCreated,
        user,
        None,
        json!({
            "computer": computer,
            "owner": owner,
            "kind": "hosted",
            "workspace": "/tmp/workspace",
        })
    );
    apply!(
        &mut state,
        EventKind::BotCreated,
        user,
        None,
        json!({
            "bot": bot,
            "owner": owner,
            "name": "Scout",
            "computer": computer,
            "chat": chat,
        })
    );
    apply!(
        &mut state,
        EventKind::GroupCreated,
        user,
        None,
        json!({"group": group, "owner": owner, "name": "Claims"})
    );
    apply!(
        &mut state,
        EventKind::GroupGrantSet,
        user,
        None,
        json!({
            "group": group,
            "principal": {"kind": "bot", "id": bot},
            "role": "post",
        })
    );
    apply!(
        &mut state,
        EventKind::MessageAdded,
        user,
        None,
        json!({"message": root, "chat": group, "text": "thread root"})
    );
    apply!(
        &mut state,
        EventKind::TaskCreated,
        user,
        None,
        json!({
            "task": task_id,
            "group": group,
            "root_message": root,
            "owner": owner,
            "state": "ready",
            "tags": [],
            "needs": [],
        })
    );
    queued!(&mut state, parent, "board_task", None::<Id>);
    apply!(
        &mut state,
        EventKind::TaskStateChanged,
        bot_author,
        Some(owner),
        json!({
            "task": task_id,
            "state": "claimed",
            "run": parent,
            "bot": bot,
            "by": owner,
        })
    );

    // A child finishes with a result while the parent owns the claim; the
    // parent then ends with the result still undelivered.
    let (child, subagent) = (Id::new(), Id::new());
    apply!(
        &mut state,
        EventKind::RunQueued,
        bot_author,
        Some(owner),
        json!({
            "run": child,
            "chat": group,
            "bot": bot,
            "command": child,
            "message": root,
            "settles_command": false,
            "origin": "subagent",
            "subagent": subagent,
            "subagent_title": "Only",
            "subagent_parent": parent,
        })
    );
    apply!(
        &mut state,
        EventKind::RunStarted,
        bot_author,
        Some(owner),
        json!({
            "run": child,
            "chat": group,
            "bot": bot,
            "command": child,
            "message": root,
            "subagent": subagent,
        })
    );
    finished!(&mut state, child);
    finished!(&mut state, parent);

    // The delivery budget allows 64 wake-ups: 64 delivery Runs continue the
    // claim one after another. All of them stay resident so the whole chain
    // is read from Hot state.
    const DELIVERIES: usize = 64;
    let (mut previous, mut binding) = (parent, parent);
    for index in 1..=DELIVERIES {
        let delivery = Id::new();
        queued!(&mut state, delivery, "subagent_delivery", Some(previous));
        // The reactor binds each delivery Run to the Task as it queues it.
        apply!(
            &mut state,
            EventKind::TaskStateChanged,
            bot_author,
            Some(owner),
            json!({
                "task": task_id,
                "state": "claimed",
                "run": delivery,
                "bot": bot,
                "by": owner,
            })
        );
        if index < DELIVERIES {
            finished!(&mut state, delivery);
        }
        previous = delivery;
        binding = delivery;
    }

    // The claim is one Run longer than the budget: the binding and the 64
    // Runs it continues are all read, so the last one still owns the Task.
    let task = state.tasks[&task_id].clone();
    let chain = state.task_chain(&task);
    assert!(
        chain.is_complete(),
        "a chain the delivery budget allows is a complete claim"
    );
    assert_eq!(chain.claim.len(), DELIVERIES + 1);
    assert_eq!(chain.claim.last(), Some(&parent));
    assert_eq!(chain.bound(), Some(binding));

    // The binding reads the result its claim still owes.
    let candidates = vec![state.runs[&child].clone()];
    let allowed = std::collections::HashSet::from([child]);
    let readable = neha_bot::run::deliveries_in_thread(
        &state,
        binding,
        candidates,
        Some(&chain),
        Some(&allowed),
    );
    assert_eq!(
        readable.iter().map(|run| run.id).collect::<Vec<_>>(),
        [child],
        "the last delivery consumes the result through the whole chain"
    );

    // It consumes that result and ends: the claim settles the Task.
    apply!(
        &mut state,
        EventKind::RunReply,
        bot_author,
        Some(owner),
        json!({
            "run": binding,
            "step": 1,
            "content": null,
            "calls": [],
            "usage": null,
            "consumed_deliveries": [child],
        })
    );
    finished!(&mut state, binding);
    // The continuation decision reads the whole 65-Run chain and settles the
    // Task without touching the record.
    let task = state.tasks[&task_id].clone();
    let chain = state.task_chain(&task);
    let snapshot = crate::board::Snapshot {
        chain,
        bound: Some(RunStatus::Succeeded),
        waiting: false,
        active_children: 0,
        undelivered: 0,
        delivery: None,
        budget_exhausted: None,
        resolved: true,
    };
    let steps = crate::board::continuation_steps(&snapshot);
    assert_eq!(
        steps,
        vec![crate::board::Step::Settle {
            state: neha::record::TaskState::Completed,
            reason: None,
        }],
        "the settled chain ends the Task"
    );
    for draft in crate::board::continuation_drafts(&task, &steps).unwrap() {
        apply!(
            &mut state,
            draft.kind,
            draft.author,
            draft.acting,
            draft.data
        );
    }
    assert_eq!(
        state.tasks[&task_id].state,
        neha::record::TaskState::Completed
    );
    assert_eq!(state.tasks[&task_id].active_run, None);
}

/// Removes one Run's projection row, as a record that lost it would read.
async fn lose_projection_row(space: &TestSpace, run: Id) {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(space.home.db_path());
    let pool = sqlx::sqlite::SqlitePool::connect_with(options)
        .await
        .unwrap();
    sqlx::query("DELETE FROM proj_runs WHERE run_id = ?")
        .bind(run.to_string())
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
}

#[tokio::test]
async fn an_unreadable_claim_refuses_the_writes_that_need_it() {
    let (mut scope, first, second, _working, _delivered) = second_delivery().await;
    let (result, subagent) = (Id::new(), Id::new());
    scope
        .record(
            vec![
                scope.queued(result, "subagent", Some(second), Some((subagent, "Result"))),
                scope.started(result, Some(subagent)),
                scope.finished(result, RunStatus::Succeeded),
            ],
            "result",
        )
        .await;
    // The record loses the first delivery: the chain cannot be walked to
    // the Run that opened the claim.
    lose_projection_row(&scope.space, first).await;
    let recorded = scope
        .space
        .plane
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events
        .len();
    {
        let space = &scope.space;
        let task = space
            .plane
            .store
            .reader()
            .task_by_id(scope.task)
            .await
            .unwrap()
            .expect("Task stays in proj_tasks");
        let chain = crate::state::task_chain::resolve(
            &space.plane.store.reader(),
            &space.plane.state,
            &task,
        )
        .await
        .unwrap();
        assert!(!chain.is_complete());

        let account = crate::identity::Account {
            id: scope.owner,
            ..account(false)
        };
        let refused = |error: Option<crate::error::ApiError>, what: &str| {
            let error = error.unwrap_or_else(|| panic!("{what} needs the whole claim"));
            assert_eq!(
                error.code(),
                neha::error::ErrorCode::Unavailable,
                "the refusal is one the caller can retry: {}",
                error.test_message()
            );
        };
        // Stop, release, and cancel all end the claim: none is written.
        refused(
            crate::commands::run_stop(
                &space.context(),
                &account,
                Id::new(),
                "stop".to_owned(),
                second,
            )
            .await
            .err(),
            "a stop",
        );
        refused(
            crate::commands::settle_from_bot(
                BoardWrite {
                    store: space.plane.store.as_ref(),
                    state: &space.plane.state,
                    groups: space.plane.locks.groups(),
                    runs: &space.plane.runs,
                    plane: &space.plane,
                },
                BoardRun {
                    bot: scope.bot,
                    run: second,
                    acting: scope.owner,
                },
                scope.task,
                neha::record::TaskState::Failed,
                Some("stale".to_owned()),
            )
            .await
            .err(),
            "a release",
        );
        refused(
            crate::commands::board::task_cancel(
                &space.context(),
                &account,
                Id::new(),
                "cancel".to_owned(),
                scope.task,
            )
            .await
            .err(),
            "a cancel",
        );
        {
            let task = space
                .plane
                .store
                .reader()
                .task_by_id(scope.task)
                .await
                .unwrap()
                .expect("Task stays in proj_tasks");
            assert_eq!(task.state, neha::record::TaskState::Claimed);
            assert_eq!(task.active_run, Some(second));
            let state = space.plane.state.read().unwrap();
            assert_eq!(state.runs[&second].status, RunStatus::Running);
        }
        assert_eq!(
            space
                .plane
                .store
                .events_from(Seq::ZERO, 10_000)
                .await
                .unwrap()
                .events
                .len(),
            recorded,
            "a refused write records nothing"
        );
    }

    // The binding then ends on its own: the reactor settles nothing it cannot
    // read, and no delivery is queued for a claim it would refuse to bind.
    scope
        .record(
            vec![scope.finished(second, RunStatus::Succeeded)],
            "second-end",
        )
        .await;
    let (hot, sql, replayed) = scope.task_everywhere().await;
    for task in [&hot, &sql, &replayed] {
        assert_eq!(task.state, neha::record::TaskState::Claimed);
        assert_eq!(task.active_run, Some(second));
    }
    let space = &scope.space;
    let child = space
        .plane
        .store
        .reader()
        .runs_by_ids(&[result])
        .await
        .unwrap()
        .runs
        .remove(0)
        .run;
    let decision =
        crate::commands::board::delivery_decision_locked(&space.plane, scope.bot, &child)
            .await
            .unwrap();
    assert_eq!(
        decision,
        crate::commands::DeliveryDecision::Wait,
        "no delivery continues a claim the record cannot walk to its start"
    );
}

#[tokio::test]
async fn canceling_a_task_ends_each_run_and_action_exactly_once() {
    let mut scope = ClaimSpace::open().await;
    let (child, subagent, binding_action, child_action) =
        (Id::new(), Id::new(), Id::new(), Id::new());
    // The binding and its child each left an Action unfinished.
    scope
        .record(
            vec![
                scope.queued(
                    child,
                    "subagent",
                    Some(scope.parent),
                    Some((subagent, "Worker")),
                ),
                scope.started(child, Some(subagent)),
                scope.action_started(scope.parent, binding_action),
                scope.action_started(child, child_action),
            ],
            "unfinished",
        )
        .await;
    {
        let space = &scope.space;
        let account = crate::identity::Account {
            id: scope.owner,
            ..account(false)
        };
        let canceled = crate::commands::board::task_cancel(
            &space.context(),
            &account,
            Id::new(),
            "cancel".to_owned(),
            scope.task,
        )
        .await;
        assert!(canceled.is_ok(), "the Task is canceled");
    }

    let events = scope
        .space
        .plane
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    let mut ended: Vec<Id> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished)
        .filter_map(|event| serde_json::from_value(event.data["run"].clone()).ok())
        .collect();
    ended.sort_unstable();
    let mut unique = ended.clone();
    unique.dedup();
    assert_eq!(ended, unique, "a Run ends at most once: {ended:?}");
    for run in [scope.parent, child] {
        assert!(ended.contains(&run), "the cancel ends {run}");
    }
    let mut actions: Vec<(Id, Id)> = events
        .iter()
        .filter(|event| event.kind == EventKind::ActionFinished)
        .filter_map(|event| {
            Some((
                serde_json::from_value(event.data["run"].clone()).ok()?,
                serde_json::from_value(event.data["action"].clone()).ok()?,
            ))
        })
        .collect();
    actions.sort_unstable();
    let mut unique = actions.clone();
    unique.dedup();
    assert_eq!(actions, unique, "an Action ends at most once: {actions:?}");
    for unfinished in [(scope.parent, binding_action), (child, child_action)] {
        assert!(
            actions.contains(&unfinished),
            "the cancel ends {unfinished:?}"
        );
    }
    let (hot, _, _) = scope.task_everywhere().await;
    assert_eq!(hot.state, neha::record::TaskState::Canceled);
}

#[tokio::test]
async fn archived_or_deleted_board_refuses_delivery_for_undelivered_subagent() {
    let space = TestSpace::open().await;
    let (owner, bot, computer, chat, board, root, task, parent, child, subagent) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    let mut seq_step = 0usize;
    let mut append_step = |drafts: Vec<EventDraft>, label: &str| {
        seq_step += 1;
        space.plane.store.append(crate::store::AppendRequest::new(
            Id::new(),
            format!("board-delivery:{seq_step}:{label}"),
            drafts,
        ))
    };
    append_step(
        vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": computer, "owner": owner, "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot, "owner": owner, "name": "Scout",
                    "computer": computer, "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::BoardCreated,
                Author::User(owner),
                json!({
                    "board": board, "owner": owner, "name": "Work",
                    "standalone": true, "claimants": [bot], "tags": [],
                }),
            ),
            EventDraft::new(
                EventKind::BoardGrantSet,
                Author::User(owner),
                json!({
                    "board": board, "principal": {"kind": "bot", "id": bot}, "role": "post",
                }),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root, "chat": board, "text": "task root"}),
            ),
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": task, "group": board, "root_message": root,
                    "owner": owner, "state": "ready", "tags": [], "needs": [],
                }),
            ),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": parent, "chat": board, "bot": bot, "command": parent,
                    "message": root, "origin": "board_task",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": parent, "chat": board, "bot": bot, "command": parent, "message": root,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({
                    "task": task, "state": "claimed", "run": parent, "bot": bot, "by": owner,
                }),
            )
            .acting(owner),
            // Child is spawned, finishes with a result, and parent finishes with
            // subagents_pending: true while child remains undelivered.
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": child, "chat": board, "bot": bot, "command": child,
                    "message": root, "origin": "subagent", "subagent": subagent,
                    "subagent_title": "Worker", "subagent_parent": parent, "input": "dig",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": child, "chat": board, "bot": bot, "command": child,
                    "message": root, "subagent": subagent,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunReply,
                Author::Bot(bot),
                json!({"run": child, "step": 1, "content": "found it", "calls": []}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run": child, "status": "succeeded", "tainted": false}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({
                    "run": parent, "status": "succeeded", "tainted": false,
                    "subagents_pending": true,
                }),
            )
            .acting(owner),
        ],
        "setup",
    )
    .await
    .unwrap();

    let child_view = space
        .plane
        .store
        .reader()
        .run_by_id(child)
        .await
        .unwrap()
        .expect("child Run exists in projection");
    assert!(matches!(
        crate::commands::board::delivery_decision_locked(&space.plane, bot, &child_view)
            .await
            .unwrap(),
        crate::commands::DeliveryDecision::Continue { .. }
    ));

    let owner_account = crate::identity::Account {
        id: owner,
        ..account(true)
    };
    crate::commands::board::board_archive(
        crate::commands::CommandEnvelope {
            context: &space.context(),
            account: &owner_account,
            command_id: Id::new(),
            fingerprint: "archive-undelivered".to_owned(),
        },
        board,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("Task stays in proj_tasks")
            .state,
        neha::record::TaskState::Ready,
        "archiving with an undelivered child must release the Task to Ready, not Completed"
    );
    assert_eq!(
        crate::commands::board::delivery_decision_locked(&space.plane, bot, &child_view)
            .await
            .unwrap(),
        crate::commands::DeliveryDecision::Wait,
        "an archived Board must not accept a deferred Subagent delivery"
    );

    crate::commands::board::board_delete(
        &space.context(),
        &owner_account,
        Id::new(),
        "delete-undelivered".to_owned(),
        board,
    )
    .await
    .unwrap();
    assert!(
        !space.state.read().unwrap().tasks.contains_key(&task),
        "deleting the Board cascade-removes its Tasks"
    );
    assert_eq!(
        crate::commands::board::delivery_decision_locked(&space.plane, bot, &child_view)
            .await
            .unwrap(),
        crate::commands::DeliveryDecision::Wait,
        "a deleted Board must not accept a deferred Subagent delivery"
    );
}

#[tokio::test]
async fn enqueue_delivery_resolves_evicted_claim_chain_before_suppressing_ordinary_child() {
    let (mut scope, first, second, _working, _delivered) = second_delivery().await;
    scope.space.plane.runs.stop();
    assert!(scope.evicted(scope.parent) && scope.evicted(first));

    // Park `second` in `Waiting` so it neither works nor queues as an active
    // non-waiting delivery, then queue a claim delivery pointing back to the
    // evicted `scope.parent`, plus an ordinary finished Subagent spawned by a
    // finished User Run in the same Thread. Without `task_chain::resolve`,
    // Hot-only `state.task_chain(task)` stops at evicted `first`, misses
    // `scope.parent`, misclassifies `claim_delivery` as ordinary, and
    // suppresses `ordinary_child`'s delivery.
    let (wait_req, claim_delivery, user_run, ordinary_child, ordinary_subagent) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    scope
        .record(
            vec![
                scope.asks_the_person(second, wait_req),
                scope.queued(
                    claim_delivery,
                    "subagent_delivery",
                    Some(scope.parent),
                    None,
                ),
                scope.queued(user_run, "user", None, None),
                scope.started(user_run, None),
                scope.finished(user_run, RunStatus::Succeeded),
                scope.queued(
                    ordinary_child,
                    "subagent",
                    Some(user_run),
                    Some((ordinary_subagent, "Ordinary")),
                ),
                scope.started(ordinary_child, Some(ordinary_subagent)),
                scope.finished(ordinary_child, RunStatus::Succeeded),
            ],
            "evicted-claim-vs-ordinary",
        )
        .await;

    // Confirm Hot-only `task_chain` indeed misses the evicted opening Run.
    {
        let task = scope
            .space
            .plane
            .store
            .reader()
            .task_by_id(scope.task)
            .await
            .unwrap()
            .expect("Task stays in proj_tasks");
        let state = scope.space.plane.state.read().unwrap();
        let hot_chain = state.task_chain(&task);
        assert!(
            !hot_chain.is_complete() && !hot_chain.is_claim(scope.parent),
            "Hot-only chain must be missing evicted parent to exercise cold resolution"
        );
    }

    let ordinary_view = scope
        .space
        .plane
        .store
        .reader()
        .run_by_id(ordinary_child)
        .await
        .unwrap()
        .expect("ordinary finished child is in proj_runs");
    neha_bot::run::enqueue_delivery_for_test(scope.space.deps(), scope.bot, &ordinary_view)
        .await
        .unwrap();

    let queued_ordinary_deliveries: Vec<Id> = scope
        .space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .filter(|run| {
            run.origin == neha::record::RunOrigin::SubagentDelivery
                && run.subagent_parent.is_none()
                && run.chat == scope.group
        })
        .map(|run| run.id)
        .collect();
    assert_eq!(
        queued_ordinary_deliveries.len(),
        1,
        "a queued claim delivery whose predecessor left Hot must not suppress an ordinary child"
    );
}
