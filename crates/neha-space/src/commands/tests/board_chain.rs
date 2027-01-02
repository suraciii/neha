//! Board Task claim chains driven through the record, for the questions Hot
//! state, the SQL projection, and a replay have to agree on.

use super::super::*;
use super::test_support::*;
use neha_record::state::{ReplayState, RunStatus, TaskView};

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
                "reason": "control_request",
                "text": "Sign in, then tell me.",
                "request": request,
            }),
        )
        .acting(self.owner)
    }

    /// The Computer the Task's Bot works on.
    fn computer(&self) -> Id {
        self.space.plane.state.read().unwrap().bots[&self.bot].computer
    }

    /// An unattended Approval request that parks `run` on a person's answer.
    fn requests_approval(&self, run: Id, approval: Id) -> EventDraft {
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(self.bot),
            json!({
                "approval": approval,
                "run": run,
                "bot": self.bot,
                "computer": self.computer(),
                "chat": self.group,
                "acting": self.owner,
                "action": Id::new(),
                "index": 0,
                "step": 1,
                "call": "call-approval",
                "tool": "shell",
                "arguments": {"command": "true"},
                "summary": "run a shell command",
                "reason": "rule",
                "cautions": [],
                "expires_at": "2030-01-01T00:00:00Z",
            }),
        )
        .acting(self.owner)
    }

    /// The unattended Approval expiry that releases `run`.
    fn approval_expires(&self, run: Id, approval: Id) -> EventDraft {
        EventDraft::new(
            EventKind::ApprovalExpired,
            Author::Bot(self.bot),
            json!({"approval": approval, "run": run}),
        )
        .acting(self.owner)
    }

    /// A Bot Message carrying a Question Card, followed by its Question request.
    fn requests_question(&self, run: Id, question: Id, message: Id) -> Vec<EventDraft> {
        vec![
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(self.bot),
                json!({
                    "message": message,
                    "chat": self.group,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
            )
            .acting(self.owner),
            EventDraft::new(
                EventKind::QuestionRequested,
                Author::Bot(self.bot),
                json!({
                    "question": question,
                    "message": message,
                    "run": run,
                    "chat": self.group,
                    "bot": self.bot,
                    "acting": self.owner,
                    "step": 1,
                    "index": 0,
                    "call": "call-question",
                    "input": {"text": "Continue?"},
                    "expires_at": "2030-01-01T00:00:00Z",
                }),
            )
            .acting(self.owner),
        ]
    }

    /// The unattended Question expiry that releases `run`.
    fn question_expires(&self, run: Id, question: Id) -> EventDraft {
        EventDraft::new(
            EventKind::QuestionExpired,
            Author::Bot(self.bot),
            json!({"question": question, "run": run}),
        )
        .acting(self.owner)
    }

    /// An unattended credential request that parks `run` on a person's answer.
    fn requests_credential(&self, run: Id, request: Id) -> EventDraft {
        EventDraft::new(
            EventKind::VaultRequested,
            Author::Bot(self.bot),
            json!({
                "request": request,
                "run": run,
                "chat": self.group,
                "bot": self.bot,
                "acting": self.owner,
                "step": 1,
                "index": 0,
                "call": "call-credential",
                "kind": "secret",
                "name": "site-api-key",
                "label": "Site API key",
                "purpose": "Use it to call the site.",
                "replace": null,
            }),
        )
        .acting(self.owner)
    }

    /// The unattended credential expiry that releases `run`.
    fn credential_expires(&self, run: Id, request: Id) -> EventDraft {
        EventDraft::new(
            EventKind::CredentialExpired,
            Author::Bot(self.bot),
            json!({"request": request, "run": run}),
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
                "reason": "control_request",
                "text": "Sign in, then tell me.",
                "request": request,
                "answer": "not_now",
            }),
        )
        .acting(self.owner)
    }

    /// The Task as the SQL projection and a replay of the record hold it.
    async fn task_everywhere(&self) -> (TaskView, TaskView, TaskView) {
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
        let mut replayed = ReplayState::default();
        for event in self
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
        {
            replayed.apply(&event).unwrap();
        }
        let replayed = replayed.task(self.task).unwrap().clone();
        (hot, sql, replayed)
    }

    /// The `neha.task.state_changed` events of the Task, in record order.
    async fn transitions(&self) -> Vec<Event> {
        self.space
            .plane
            .store
            .reader()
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
        .reader()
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
    let mut state = ReplayState::default();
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
    let task = state.task(task_id).unwrap().clone();
    let chain = state.task_chain(&task);
    assert!(
        chain.is_complete(),
        "a chain the delivery budget allows is a complete claim"
    );
    assert_eq!(chain.claim.len(), DELIVERIES + 1);
    assert_eq!(chain.claim.last(), Some(&parent));
    assert_eq!(chain.bound(), Some(binding));

    // The binding reads the result its claim still owes.
    let candidates = vec![state.run_record(child).unwrap().clone()];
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
    let task = state.task(task_id).unwrap().clone();
    let chain = state.task_chain(&task);
    let snapshot = crate::board::Snapshot {
        chain,
        bound: Some(RunStatus::Succeeded),
        bound_stop_cause: None,
        waiting: false,
        active_children: 0,
        undelivered: 0,
        delivery: None,
        process_wake: None,
        budget_exhausted: None,
        resolved: true,
        expired_wait: false,
        honest_writable: true,
    };
    let steps = crate::board::continuation_steps(&snapshot);
    assert_eq!(
        steps,
        vec![crate::board::Step::Settle {
            state: neha::record::TaskState::InProgress,
            reason: None,
        }],
        "the settled chain leaves the Task in progress"
    );
    for draft in crate::board::continuation_drafts(&task, &steps, true).unwrap() {
        apply!(
            &mut state,
            draft.kind,
            draft.author,
            draft.acting,
            draft.data
        );
    }
    assert_eq!(
        state.task(task_id).unwrap().state,
        neha::record::TaskState::InProgress
    );
    assert_eq!(state.task(task_id).unwrap().active_run, None);
}

/// Removes one Run's projection row, as a record that lost it would read.
async fn lose_projection_row(space: &TestSpace, run: Id) {
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(space.home.db_path());
    let pool = sqlx::sqlite::SqlitePool::connect_with(options)
        .await
        .unwrap();
    sqlx::query("DELETE FROM runs WHERE run_id = ?")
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
        .reader()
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
            .expect("Task stays in tasks");
        let chain = neha_record::state::task_chain::resolve(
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
                &space.context().runs_env(),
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
                scope.group,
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
                &space.context().board_env(),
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
                .expect("Task stays in tasks");
            assert_eq!(task.state, neha::record::TaskState::Claimed);
            assert_eq!(task.active_run, Some(second));
            let state = space.plane.state.read().unwrap();
            assert_eq!(state.runs[&second].status, RunStatus::Running);
        }
        assert_eq!(
            space
                .plane
                .store
                .reader()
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
            &space.context().board_env(),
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
        .reader()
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
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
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
            context: &space.context().board_env(),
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
            .expect("Task stays in tasks")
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
        &space.context().board_env(),
        &owner_account,
        Id::new(),
        "delete-undelivered".to_owned(),
        board,
    )
    .await
    .unwrap();
    assert!(
        space
            .plane
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .is_none(),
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
async fn archived_thread_pauses_delivery_until_restored() {
    let space = TestSpace::open().await;
    let (owner, bot, computer, chat, group, root, child) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    space
        .record(
            Id::new(),
            "thread-delivery:setup",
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
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Delivery"}),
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
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": child, "chat": group, "bot": bot, "command": child,
                        "message": root, "settles_command": false, "origin": "user",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": child, "chat": group, "bot": bot, "command": child,
                        "message": root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": child, "status": "succeeded", "tainted": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let child_view = space
        .plane
        .store
        .reader()
        .run_by_id(child)
        .await
        .unwrap()
        .expect("child Run exists in projection");
    assert_eq!(
        crate::commands::board::delivery_decision_locked(&space.plane, bot, &child_view)
            .await
            .unwrap(),
        crate::commands::DeliveryDecision::Ordinary {
            excluded_runs: Vec::new()
        },
        "an active Thread accepts the delivery decision"
    );

    let owner_account = crate::identity::Account {
        id: owner,
        ..account(true)
    };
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
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        CommandCall::ThreadArchive {
            chat: group,
            thread: root,
            archived: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        crate::commands::board::delivery_decision_locked(&space.plane, bot, &child_view)
            .await
            .unwrap(),
        crate::commands::DeliveryDecision::Wait,
        "an archived Thread must not accept a deferred delivery"
    );

    crate::commands::execute(
        &space.context(),
        &owner_account,
        &session,
        Id::new(),
        CommandCall::ThreadArchive {
            chat: group,
            thread: root,
            archived: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        crate::commands::board::delivery_decision_locked(&space.plane, bot, &child_view)
            .await
            .unwrap(),
        crate::commands::DeliveryDecision::Ordinary {
            excluded_runs: Vec::new()
        },
        "restoring the Thread resumes the delivery decision"
    );
}

#[tokio::test]
async fn enqueue_delivery_resolves_evicted_claim_chain_before_suppressing_ordinary_child() {
    let (mut scope, first, second, _working, _delivered) = second_delivery().await;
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
            .expect("Task stays in tasks");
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
        .expect("ordinary finished child is in runs");
    match crate::commands::board::delivery_decision_locked(
        &scope.space.plane,
        scope.bot,
        &ordinary_view,
    )
    .await
    .unwrap()
    {
        crate::commands::DeliveryDecision::Ordinary { excluded_runs } => {
            assert!(
                excluded_runs.contains(&claim_delivery) && excluded_runs.contains(&second),
                "Ordinary delivery decision must exclude active claim-chain Runs: {excluded_runs:?}"
            );
        }
        other => panic!("expected Ordinary delivery decision, got {other:?}"),
    }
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

#[tokio::test]
async fn a_running_notify_on_exit_background_process_holds_a_board_task_until_its_wake_settles() {
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    // Ordering 1 (slow background process): parent Run finishes while a
    // `notify_on_exit` background process is running -> Task stays Claimed ->
    // process exits and queues a linked ProcessEvent wake -> Task binds the
    // wake -> wake finishes -> Task settles Completed.
    let mut scope = ClaimSpace::open().await;
    let computer = scope
        .space
        .plane
        .state
        .read()
        .unwrap()
        .bots
        .get(&scope.bot)
        .unwrap()
        .computer;
    let owner_key = neha_bot::process_events::owner_key(scope.group, Some(scope.root), scope.owner);
    scope
        .space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-slow".to_owned(),
            bot_id: scope.bot,
            chat_id: scope.group,
            thread_id: Some(scope.root),
            origin_message_id: scope.root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: scope.owner,
            owner_key: owner_key.clone(),
            label: "codex · implement".to_owned(),
            command_summary: "codex exec 'implement'".to_owned(),
            cwd: "/tmp/workspace".to_owned(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: Some(180),
            watch_max_secs: Some(3600),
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
        })
        .await
        .unwrap();

    scope
        .record(
            vec![scope.finished(scope.parent, RunStatus::Succeeded)],
            "parent-finishes-while-bg-running",
        )
        .await;
    let task = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        task.state,
        neha::record::TaskState::Claimed,
        "running notify_on_exit background process holds Board Task Claimed"
    );
    assert_eq!(task.active_run, Some(scope.parent));

    scope
        .space
        .plane
        .store
        .processes()
        .mark_background_process_exited(computer, "bg-slow".to_owned(), Some(0), 2_000)
        .await
        .unwrap();
    let wake = Id::new();
    scope
        .record(
            vec![scope.queued(wake, "process_event", Some(scope.parent), None)],
            "wake-queued-after-parent",
        )
        .await;
    let task = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.state, neha::record::TaskState::Claimed);
    assert_eq!(
        task.active_run,
        Some(wake),
        "linked ProcessEvent wake takes over the Board Task binding"
    );

    scope
        .record(
            vec![
                scope.started(wake, None),
                scope.finished(wake, RunStatus::Succeeded),
            ],
            "wake-finishes",
        )
        .await;
    let task = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        task.state,
        neha::record::TaskState::InProgress,
        "Task settles InProgress once the bound wake finishes with no active background processes"
    );

    // Ordering 2 (fast background process): process exits and queues its
    // linked ProcessEvent wake while `parent` is still Running -> `parent`
    // finishes -> Task binds the already-queued Hot wake instead of settling
    // Completed early -> wake finishes -> Task settles Completed.
    let mut fast = ClaimSpace::open().await;
    let fast_wake = Id::new();
    fast.record(
        vec![fast.queued(fast_wake, "process_event", Some(fast.parent), None)],
        "fast-wake-queued-while-parent-running",
    )
    .await;
    let task = fast
        .space
        .plane
        .store
        .reader()
        .task_by_id(fast.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.state, neha::record::TaskState::Claimed);
    assert_eq!(task.active_run, Some(fast.parent));

    fast.record(
        vec![fast.finished(fast.parent, RunStatus::Succeeded)],
        "fast-parent-finishes",
    )
    .await;
    let task = fast
        .space
        .plane
        .store
        .reader()
        .task_by_id(fast.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.state, neha::record::TaskState::Claimed);
    assert_eq!(
        task.active_run,
        Some(fast_wake),
        "parent finishing binds an already-queued Hot ProcessEvent wake instead of settling early"
    );

    fast.record(
        vec![
            fast.started(fast_wake, None),
            fast.finished(fast_wake, RunStatus::Succeeded),
        ],
        "fast-wake-finishes",
    )
    .await;
    let task = fast
        .space
        .plane
        .store
        .reader()
        .task_by_id(fast.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.state, neha::record::TaskState::InProgress);

    // Fire-and-forget process (`notify_on_exit: false`) does NOT hold a Task open.
    let mut detached = ClaimSpace::open().await;
    let detached_computer = detached
        .space
        .plane
        .state
        .read()
        .unwrap()
        .bots
        .get(&detached.bot)
        .unwrap()
        .computer;
    detached
        .space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: detached_computer,
            session_id: "bg-dev-server".to_owned(),
            bot_id: detached.bot,
            chat_id: detached.group,
            thread_id: Some(detached.root),
            origin_message_id: detached.root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: detached.owner,
            owner_key: neha_bot::process_events::owner_key(
                detached.group,
                Some(detached.root),
                detached.owner,
            ),
            label: "dev server".to_owned(),
            command_summary: "npm run dev".to_owned(),
            cwd: "/tmp/workspace".to_owned(),
            pty: false,
            notify_on_exit: false,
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
        })
        .await
        .unwrap();
    detached
        .record(
            vec![detached.finished(detached.parent, RunStatus::Succeeded)],
            "detached-parent-finishes",
        )
        .await;
    let task = detached
        .space
        .plane
        .store
        .reader()
        .task_by_id(detached.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        task.state,
        neha::record::TaskState::InProgress,
        "a notify_on_exit=false background process must not pin a Board Task open"
    );

    // Real `process_wake::enqueue` links a `notify_on_exit` exit wake on an
    // attached Group Board (ContainerKind::Group) so the reactor rebinds the
    // Task instead of settling early.
    let mut group_enqueue = ClaimSpace::open().await;
    let ge_computer = group_enqueue
        .space
        .plane
        .state
        .read()
        .unwrap()
        .bots
        .get(&group_enqueue.bot)
        .unwrap()
        .computer;
    group_enqueue
        .space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: ge_computer,
            session_id: "bg-group-real-wake".to_owned(),
            bot_id: group_enqueue.bot,
            chat_id: group_enqueue.group,
            thread_id: Some(group_enqueue.root),
            origin_message_id: group_enqueue.root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: group_enqueue.owner,
            owner_key: neha_bot::process_events::owner_key(
                group_enqueue.group,
                Some(group_enqueue.root),
                group_enqueue.owner,
            ),
            label: "codex · group".to_owned(),
            command_summary: "codex exec 'group'".to_owned(),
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
        })
        .await
        .unwrap();
    group_enqueue
        .record(
            vec![group_enqueue.finished(group_enqueue.parent, RunStatus::Succeeded)],
            "group-parent-finishes",
        )
        .await;
    group_enqueue
        .space
        .plane
        .store
        .processes()
        .mark_background_process_exited(
            ge_computer,
            "bg-group-real-wake".to_owned(),
            Some(0),
            2_000,
        )
        .await
        .unwrap();
    let outcome = neha_bot::run::process_wake::enqueue(
        &group_enqueue.space.deps().plane,
        ge_computer,
        "bg-group-real-wake",
        neha_bot::run::process_wake::WakeKind::Ended {
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("all tests passed\n"),
            stage: neha_bot::run::process_wake::EndStage::Confirmed,
        },
    )
    .await;
    assert_eq!(
        outcome,
        neha_bot::run::process_wake::WakeOutcome::Queued(group_enqueue.bot)
    );
    let task = group_enqueue
        .space
        .plane
        .store
        .reader()
        .task_by_id(group_enqueue.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        task.state,
        neha::record::TaskState::Claimed,
        "attached Group Board Task must stay Claimed when real process_wake::enqueue binds the wake"
    );
    assert_ne!(
        task.active_run,
        Some(group_enqueue.parent),
        "attached Group Board Task must rebind to the enqueued ProcessEvent wake"
    );

    // An unbound linked ProcessEvent wake that already started (`Running`)
    // while `parent` was `Waiting` must neither allow premature Completed
    // settlement nor leak if `parent` fails (cascade cancels it).
    let mut active_wake = ClaimSpace::open().await;
    let req_id = Id::new();
    let wake_id = Id::new();
    active_wake
        .record(
            vec![
                active_wake.asks_the_person(active_wake.parent, req_id),
                active_wake.queued(wake_id, "process_event", Some(active_wake.parent), None),
                active_wake.started(wake_id, None),
            ],
            "unbound-wake-running-while-parent-waiting",
        )
        .await;
    active_wake
        .record(
            vec![active_wake.finished(active_wake.parent, RunStatus::Failed)],
            "parent-fails-cascading-running-wake",
        )
        .await;
    let task = active_wake
        .space
        .plane
        .store
        .reader()
        .task_by_id(active_wake.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.state, neha::record::TaskState::Failed);
    let wake_row = active_wake
        .space
        .plane
        .store
        .reader()
        .run_by_id(wake_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        wake_row.status,
        RunStatus::Cancelled,
        "failing the Task must cascade-cancel an active unbound ProcessEvent wake"
    );

    // Cleanup cascade removing the last holding background process settles the
    // held Board Task instead of stranding it in Claimed.
    let mut cascade = ClaimSpace::open().await;
    let cascade_computer = cascade
        .space
        .plane
        .state
        .read()
        .unwrap()
        .bots
        .get(&cascade.bot)
        .unwrap()
        .computer;
    cascade
        .space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: cascade_computer,
            session_id: "bg-cascade".to_owned(),
            bot_id: cascade.bot,
            chat_id: cascade.group,
            thread_id: Some(cascade.root),
            origin_message_id: cascade.root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: cascade.owner,
            owner_key: neha_bot::process_events::owner_key(
                cascade.group,
                Some(cascade.root),
                cascade.owner,
            ),
            label: "codex · cascade".to_owned(),
            command_summary: "codex exec 'cascade'".to_owned(),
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
        })
        .await
        .unwrap();
    cascade
        .record(
            vec![cascade.finished(cascade.parent, RunStatus::Succeeded)],
            "cascade-parent-finishes",
        )
        .await;
    let holder = cascade.space.deps().plane.clone();
    let cleanup = neha_bot::process_events::Cleanup::from_parts(
        holder.store.backend(),
        holder.secrets.as_ref(),
        holder.links.as_ref(),
        holder.process_sessions(),
    )
    .with_settler(&holder.host);
    cleanup.bot_on_computer(cascade.bot, cascade_computer).await;
    let task = cascade
        .space
        .plane
        .store
        .reader()
        .task_by_id(cascade.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        task.state,
        neha::record::TaskState::InProgress,
        "cascade removing a holding background process must settle the bound Board Task"
    );

    // Lock-rank regression test: revoking a Computer Grant under
    // `Rank::ComputerAssignments` inside `command_root` while a granted-Local
    // `notify_on_exit` process holds a bound Task with a dependent `Waiting`
    // Task must neither self-deadlock nor invert lock rank, must settle the
    // held Task `Completed`, and must unlock the dependent Task asynchronously.
    let mut grant_revoke = ClaimSpace::open().await;
    let granted_local = Id::new();
    let dep_root = Id::new();
    let dep_task = Id::new();
    grant_revoke
        .record(
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(grant_revoke.owner),
                    json!({
                        "computer": granted_local,
                        "owner": grant_revoke.owner,
                        "kind": "local",
                        "name": "DevBox",
                        "workspace": "/tmp/devbox",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerGrantAdded,
                    Author::User(grant_revoke.owner),
                    json!({
                        "computer": granted_local,
                        "bot": grant_revoke.bot,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(grant_revoke.owner),
                    json!({"message": dep_root, "chat": grant_revoke.group, "text": "dependent"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(grant_revoke.owner),
                    json!({
                        "task": dep_task,
                        "group": grant_revoke.group,
                        "root_message": dep_root,
                        "owner": grant_revoke.owner,
                        "state": "waiting",
                        "tags": [],
                        "needs": [grant_revoke.task],
                    }),
                ),
            ],
            "grant-and-dependent-task",
        )
        .await;
    grant_revoke
        .space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: granted_local,
            session_id: "bg-granted-revoke".to_owned(),
            bot_id: grant_revoke.bot,
            chat_id: grant_revoke.group,
            thread_id: Some(grant_revoke.root),
            origin_message_id: grant_revoke.root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: grant_revoke.owner,
            owner_key: neha_bot::process_events::owner_key(
                grant_revoke.group,
                Some(grant_revoke.root),
                grant_revoke.owner,
            ),
            label: "codex · granted".to_owned(),
            command_summary: "codex exec 'granted'".to_owned(),
            cwd: "/tmp/devbox".to_owned(),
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
        })
        .await
        .unwrap();
    grant_revoke
        .record(
            vec![grant_revoke.finished(grant_revoke.parent, RunStatus::Succeeded)],
            "granted-parent-finishes",
        )
        .await;
    let owner_account = crate::identity::Account {
        id: grant_revoke.owner,
        ..account(true)
    };
    let revoke_plane = grant_revoke.space.plane.clone();
    let bot_id = grant_revoke.bot;
    let revoke_result = crate::commands::command_root(async move {
        let context = revoke_plane.dispatch_context(Id::new());
        let context = context.computers_env();
        crate::commands::computer_grant_remove(
            &context,
            &owner_account,
            Id::new(),
            "revoke-granted-local".to_owned(),
            granted_local,
            bot_id,
        )
        .await
    })
    .await;
    if let Err(error) = revoke_result {
        panic!(
            "computer_grant_remove must succeed without lock-rank violation: {}",
            error.test_message()
        );
    }
    let task = grant_revoke
        .space
        .plane
        .store
        .reader()
        .task_by_id(grant_revoke.task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.state, neha::record::TaskState::InProgress);
    let dep = grant_revoke
        .space
        .plane
        .store
        .reader()
        .task_by_id(dep_task)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        dep.state,
        neha::record::TaskState::Waiting,
        "dependent Task must stay Waiting until the parent Task is explicitly completed: {:?}",
        dep.state
    );
}

#[tokio::test]
async fn a_paused_task_thread_refuses_process_event_wakes() {
    use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    let scope = ClaimSpace::open().await;
    let computer = scope
        .space
        .plane
        .state
        .read()
        .unwrap()
        .bots
        .get(&scope.bot)
        .unwrap()
        .computer;
    scope
        .space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-paused".to_owned(),
            bot_id: scope.bot,
            chat_id: scope.group,
            thread_id: Some(scope.root),
            origin_message_id: scope.root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: scope.owner,
            owner_key: neha_bot::process_events::owner_key(
                scope.group,
                Some(scope.root),
                scope.owner,
            ),
            label: "codex · paused".to_owned(),
            command_summary: "codex exec 'paused'".to_owned(),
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
        })
        .await
        .unwrap();
    let account = crate::identity::Account {
        id: scope.owner,
        ..account(false)
    };
    crate::commands::run_stop(
        &scope.space.context().runs_env(),
        &account,
        Id::new(),
        "stop-bound".to_owned(),
        scope.parent,
    )
    .await
    .unwrap();
    let task = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .expect("Task stays in tasks");
    assert_eq!(task.state, neha::record::TaskState::Paused);

    scope
        .space
        .plane
        .store
        .processes()
        .mark_background_process_exited(computer, "bg-paused".to_owned(), Some(0), 2_000)
        .await
        .unwrap();
    let outcome = neha_bot::run::process_wake::enqueue(
        &scope.space.deps().plane,
        computer,
        "bg-paused",
        neha_bot::run::process_wake::WakeKind::Ended {
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("done\n"),
            stage: neha_bot::run::process_wake::EndStage::Confirmed,
        },
    )
    .await;
    assert_eq!(
        outcome,
        neha_bot::run::process_wake::WakeOutcome::Refused,
        "a paused Task's Thread must not be woken by a background process exit"
    );
    let process_runs = scope
        .space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .filter(|run| {
            run.chat == scope.group && run.origin == neha::record::RunOrigin::ProcessEvent
        })
        .count();
    assert_eq!(
        process_runs, 0,
        "no ProcessEvent wake Run may be queued for a paused Task's Thread"
    );
}

#[tokio::test]
async fn bot_host_verifies_board_task_and_process_event_origin_messages() {
    use neha::record::RunOrigin;
    use neha_bot::ports::{BotHost as _, RunOriginCheck, RunOriginMessage};

    let space = TestSpace::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let board = Id::new();
    let direct_root = Id::new();
    let direct_task = Id::new();
    let direct_run = Id::new();
    let routed_origin = Id::new();
    let routed_root = Id::new();
    let routed_task = Id::new();
    let routed_run = Id::new();
    let subagent = Id::new();
    let child_run = Id::new();

    space
        .plane
        .store
        .append(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            "verify-origin-setup".to_owned(),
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
                        "board": board, "owner": owner, "name": "Ops",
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
                    json!({"message": direct_root, "chat": board, "text": "Direct request"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": direct_task, "group": board, "root_message": direct_root,
                        "owner": owner, "state": "ready", "tags": [], "needs": [],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": direct_run, "chat": board, "bot": bot, "command": direct_run,
                        "message": direct_root, "origin": "board_task",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": direct_run, "chat": board, "bot": bot, "command": direct_run,
                        "message": direct_root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({
                        "task": direct_task, "state": "claimed", "run": direct_run,
                        "bot": bot, "by": owner,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": routed_root, "chat": board, "text": "Bot task summary"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::Bot(bot),
                    json!({
                        "task": routed_task, "group": board, "root_message": routed_root,
                        "owner": owner, "state": "ready", "tags": [], "needs": [],
                        "origin_message": routed_origin,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": routed_run, "chat": board, "bot": bot, "command": routed_run,
                        "message": routed_root, "origin": "board_task",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": routed_run, "chat": board, "bot": bot, "command": routed_run,
                        "message": routed_root,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::Bot(bot),
                    json!({
                        "task": routed_task, "state": "claimed", "run": routed_run,
                        "bot": bot, "by": owner,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": child_run, "chat": board, "bot": bot, "command": child_run,
                        "message": direct_root, "origin": "subagent", "subagent": subagent,
                        "subagent_title": "Child", "subagent_parent": direct_run, "input": "go",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    // BoardTask: direct Task resolves to Direct(root_message).
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: direct_run,
                origin: RunOrigin::BoardTask,
                parent_run: None,
                chat: board,
                thread: direct_root,
                anchor_message: direct_root,
            })
            .await
            .unwrap(),
        RunOriginMessage::Direct(direct_root)
    );
    // BoardTask: routed Task resolves to Override(origin_message).
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: routed_run,
                origin: RunOrigin::BoardTask,
                parent_run: None,
                chat: board,
                thread: routed_root,
                anchor_message: routed_root,
            })
            .await
            .unwrap(),
        RunOriginMessage::Override(routed_origin)
    );
    // BoardTask: wrong chat, wrong anchor message, and missing Run all fail closed with Unverifiable.
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: direct_run,
                origin: RunOrigin::BoardTask,
                parent_run: None,
                chat: Id::new(),
                thread: direct_root,
                anchor_message: direct_root,
            })
            .await
            .unwrap(),
        RunOriginMessage::Unverifiable
    );
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: direct_run,
                origin: RunOrigin::BoardTask,
                parent_run: None,
                chat: board,
                thread: direct_root,
                anchor_message: Id::new(),
            })
            .await
            .unwrap(),
        RunOriginMessage::Unverifiable
    );
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: Id::new(),
                origin: RunOrigin::BoardTask,
                parent_run: None,
                chat: board,
                thread: direct_root,
                anchor_message: direct_root,
            })
            .await
            .unwrap(),
        RunOriginMessage::Unverifiable
    );

    // ProcessEvent: bound directly or via parent_run inherits Override / Direct(task.root_message).
    let wake_run = Id::new();
    let reply_anchor = Id::new();
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: routed_run,
                origin: RunOrigin::ProcessEvent,
                parent_run: None,
                chat: board,
                thread: routed_root,
                anchor_message: reply_anchor,
            })
            .await
            .unwrap(),
        RunOriginMessage::Override(routed_origin)
    );
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: wake_run,
                origin: RunOrigin::ProcessEvent,
                parent_run: Some(routed_run),
                chat: board,
                thread: routed_root,
                anchor_message: reply_anchor,
            })
            .await
            .unwrap(),
        RunOriginMessage::Override(routed_origin)
    );
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: wake_run,
                origin: RunOrigin::ProcessEvent,
                parent_run: Some(direct_run),
                chat: board,
                thread: direct_root,
                anchor_message: reply_anchor,
            })
            .await
            .unwrap(),
        RunOriginMessage::Direct(direct_root)
    );
    // ProcessEvent: mismatched thread or unbound wake (e.g. 1:1 Chat) falls back to anchor_message.
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: wake_run,
                origin: RunOrigin::ProcessEvent,
                parent_run: Some(routed_run),
                chat: board,
                thread: Id::new(),
                anchor_message: reply_anchor,
            })
            .await
            .unwrap(),
        RunOriginMessage::Direct(reply_anchor)
    );
    let chat_anchor = Id::new();
    assert_eq!(
        space
            .plane
            .verify_run_origin_message(RunOriginCheck {
                run: Id::new(),
                origin: RunOrigin::ProcessEvent,
                parent_run: None,
                chat,
                thread: chat_anchor,
                anchor_message: chat_anchor,
            })
            .await
            .unwrap(),
        RunOriginMessage::Direct(chat_anchor)
    );

    // has_pending_claim_work distinguishes active claim child vs none.
    assert!(
        space
            .plane
            .has_pending_claim_work(direct_run)
            .await
            .unwrap(),
        "active Subagent child keeps claim work pending"
    );
    assert!(
        !space
            .plane
            .has_pending_claim_work(routed_run)
            .await
            .unwrap(),
        "bound Run without active or undelivered children has no pending claim work"
    );
    assert!(
        !space.plane.has_pending_claim_work(child_run).await.unwrap(),
        "a Subagent Run itself never reports pending claim work"
    );
}

#[tokio::test]
async fn an_expired_unattended_wait_reclaims_the_blocked_task() {
    for kind in ["approval", "question", "credential"] {
        let mut scope = ClaimSpace::open().await;
        let request = Id::new();
        let (requests, expiry) = match kind {
            "approval" => (
                vec![scope.requests_approval(scope.parent, request)],
                scope.approval_expires(scope.parent, request),
            ),
            "question" => (
                scope.requests_question(scope.parent, request, Id::new()),
                scope.question_expires(scope.parent, request),
            ),
            "credential" => (
                vec![scope.requests_credential(scope.parent, request)],
                scope.credential_expires(scope.parent, request),
            ),
            other => panic!("unsupported wait kind {other}"),
        };
        scope.record(requests, "requests").await;
        let (_, sql, replayed) = scope.task_everywhere().await;
        for (where_, task) in [("SQL", &sql), ("replay", &replayed)] {
            assert_eq!(
                task.state,
                neha::record::TaskState::Blocked,
                "{kind}: {where_} blocks the Task while the wait is pending"
            );
            assert_eq!(task.active_run, Some(scope.parent), "{kind}: {where_}");
        }

        let expiry_kind = expiry.kind;
        scope.record(vec![expiry], "expires").await;
        let (_, sql, replayed) = scope.task_everywhere().await;
        for (where_, task) in [("SQL", &sql), ("replay", &replayed)] {
            assert_eq!(
                task.state,
                neha::record::TaskState::Claimed,
                "{kind}: {where_} reclaims the Task once nobody answers"
            );
            assert_eq!(task.active_run, Some(scope.parent), "{kind}: {where_}");
        }
        let states: Vec<Value> = scope
            .transitions()
            .await
            .iter()
            .map(|event| event.data["state"].clone())
            .collect();
        assert_eq!(
            states,
            vec![json!("claimed"), json!("blocked"), json!("claimed")],
            "{kind}: one block and one reclaim after the expiry: {states:?}"
        );
        // The expiry event and the reclaim commit in the same batch, with the
        // Task transition written before the wait release it answers.
        let events = scope
            .space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events;
        let expired = events
            .iter()
            .position(|event| event.kind == expiry_kind)
            .expect("the expiry event is recorded");
        let challenged = &events[expired - 1];
        assert_eq!(challenged.kind, EventKind::TaskStateChanged, "{kind}");
        assert_eq!(challenged.data["state"], json!("claimed"), "{kind}");
        assert_eq!(
            challenged.command, events[expired].command,
            "{kind}: the reclaim commits with its expiry"
        );
    }
}

#[tokio::test]
async fn stopping_a_task_binding_records_user_stop_and_pauses_the_task() {
    let scope = ClaimSpace::open().await;
    let account = crate::identity::Account {
        id: scope.owner,
        ..account(false)
    };
    let outcome = crate::commands::run_stop(
        &scope.space.context().runs_env(),
        &account,
        Id::new(),
        "stop-bound".to_owned(),
        scope.parent,
    )
    .await
    .unwrap();
    let stopped = outcome
        .events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunFinished && event.data["run"] == json!(scope.parent)
        })
        .expect("the stopped Run's end");
    assert_eq!(stopped.data["status"], json!("cancelled"));
    assert_eq!(
        stopped.data["stop_cause"],
        json!("user_stop"),
        "the User's own Stop is recorded as the cause"
    );
    let task = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .expect("Task stays in tasks");
    assert_eq!(task.state, neha::record::TaskState::Paused);
    assert_eq!(task.active_run, None, "a paused Task holds no binding");
}

#[tokio::test]
async fn a_user_reply_in_a_paused_tasks_thread_resumes_it() {
    let mut scope = ClaimSpace::open().await;
    let account = crate::identity::Account {
        id: scope.owner,
        ..account(false)
    };
    crate::commands::run_stop(
        &scope.space.context().runs_env(),
        &account,
        Id::new(),
        "stop-bound".to_owned(),
        scope.parent,
    )
    .await
    .unwrap();
    let paused = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .expect("Task stays in tasks");
    assert_eq!(paused.state, neha::record::TaskState::Paused);

    scope
        .record(
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(scope.owner),
                json!({
                    "message": Id::new(),
                    "chat": scope.group,
                    "text": "Continue",
                    "reply_to": scope.root,
                }),
            )],
            "user-reply",
        )
        .await;

    let resumed = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .expect("Task stays in tasks");
    assert_eq!(resumed.state, neha::record::TaskState::InProgress);
    let last = resumed.state_history.as_ref().unwrap().last().unwrap();
    assert_eq!(last.source, neha::record::TaskTransitionSource::User);
    assert_eq!(last.from, Some(neha::record::TaskState::Paused));
    assert_eq!(last.to, neha::record::TaskState::InProgress);
}

#[tokio::test]
async fn stopping_a_finished_task_binding_pauses_without_rewriting_the_runs_end() {
    let mut scope = ClaimSpace::open().await;
    let (child, subagent) = (Id::new(), Id::new());
    scope
        .record(
            vec![
                scope.queued(
                    child,
                    "subagent",
                    Some(scope.parent),
                    Some((subagent, "Review")),
                ),
                scope.started(child, Some(subagent)),
                scope.finished(scope.parent, RunStatus::Succeeded),
            ],
            "finished-with-child",
        )
        .await;
    let task = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .expect("Task stays in tasks");
    assert_eq!(
        task.state,
        neha::record::TaskState::Claimed,
        "the live child keeps the claim"
    );

    let account = crate::identity::Account {
        id: scope.owner,
        ..account(false)
    };
    let outcome = crate::commands::run_stop(
        &scope.space.context().runs_env(),
        &account,
        Id::new(),
        "stop-finished-bound".to_owned(),
        scope.parent,
    )
    .await
    .unwrap();
    assert!(
        !outcome.events.iter().any(|event| {
            event.kind == EventKind::RunFinished && event.data["run"] == json!(scope.parent)
        }),
        "the finished Run's end is not rewritten"
    );
    let task = scope
        .space
        .plane
        .store
        .reader()
        .task_by_id(scope.task)
        .await
        .unwrap()
        .expect("Task stays in tasks");
    assert_eq!(task.state, neha::record::TaskState::Paused);
    let child_end = outcome
        .events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(child))
        .expect("the claim's child ends with the stop");
    assert!(
        child_end.data.get("stop_cause").is_none(),
        "a cascade is not a User Stop: {}",
        child_end.data
    );
}
