//! Read-time Task Status hydration, permission pruning, and refresh.

use super::super::*;
use super::test_support::*;
use neha::surface::{CommandCall, TaskStatusThreadTarget};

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
    call: CommandCall,
) -> Result<Value, crate::error::ApiError> {
    crate::commands::execute(&space.context(), account, &session(), Id::new(), call)
        .await
        .map(|outcome| outcome.result)
}

async fn chat_read(space: &TestSpace, account: &crate::identity::Account, chat: Id) -> Vec<Value> {
    let result = execute(
        space,
        account,
        CommandCall::ConversationRead {
            conversation: chat,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await
    .expect("chat_read succeeds");
    result["messages"].as_array().cloned().unwrap_or_default()
}

async fn event_count(space: &TestSpace) -> usize {
    space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events
        .len()
}

struct StatusSpace {
    space: TestSpace,
    owner: crate::identity::Account,
    member: crate::identity::Account,
    group1: Id,
    group2: Id,
    root1: Id,
    root2: Id,
    task1: Id,
    task2: Id,
    card_list: Id,
    card_list_total: Id,
    card_hidden: Id,
    card_ref: Id,
    card_ref_mention: Id,
    card_detail: Id,
}

impl StatusSpace {
    async fn open() -> Self {
        let space = TestSpace::open().await;
        let owner = crate::identity::Account {
            id: Id::new(),
            ..account(true)
        };
        let member = crate::identity::Account {
            id: Id::new(),
            ..account(false)
        };
        let bot1 = Id::new();
        let bot2 = Id::new();
        let group1 = Id::new();
        let group2 = Id::new();
        let root1 = Id::new();
        let root2 = Id::new();
        let root_mention = Id::new();
        let task1 = Id::new();
        let task2 = Id::new();
        let task_mention = Id::new();
        let card_list = Id::new();
        let card_list_total = Id::new();
        let card_hidden = Id::new();
        let card_ref = Id::new();
        let card_ref_mention = Id::new();
        let card_detail = Id::new();
        let by = Author::User(owner.id);
        let mut drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                by,
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Bob", "is_admin": false}),
            ),
        ];
        for (bot, name) in [(bot1, "Alpha Bot"), (bot2, "Beta Bot")] {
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
            EventKind::UserPrimaryBotSet,
            by,
            json!({"user": owner.id, "bot": bot2}),
        ));
        drafts.push(EventDraft::new(
            EventKind::GroupCreated,
            by,
            json!({"group": group1, "owner": owner.id, "name": "Launch"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::GroupCreated,
            by,
            json!({"group": group2, "owner": owner.id, "name": "Archive"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::GroupMemberAdded,
            by,
            json!({"group": group1, "member": {"kind": "user", "id": member.id},
                   "added_by": owner.id}),
        ));
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            by,
            json!({"group": group1, "principal": {"kind": "bot", "id": bot1}, "role": "post"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            by,
            json!({"group": group2, "principal": {"kind": "bot", "id": bot2}, "role": "post"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            by,
            json!({"message": root1, "chat": group1, "text": "Alpha thread"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            by,
            json!({"message": root2, "chat": group2, "text": "Beta thread"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            by,
            json!({"message": root_mention, "chat": group1, "text": "@dev"}),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::TaskCreated,
                by,
                json!({"task": task1, "group": group1, "root_message": root1,
                       "title": "Alpha", "owner": owner.id, "assignee": bot1,
                       "tags": [], "needs": [], "state": "ready"}),
            )
            .at_version(2),
        );
        drafts.push(
            EventDraft::new(
                EventKind::TaskCreated,
                by,
                json!({"task": task_mention, "group": group1, "root_message": root_mention,
                       "owner": owner.id, "tags": [], "needs": [], "state": "ready"}),
            )
            .at_version(2),
        );
        drafts.push(
            EventDraft::new(
                EventKind::TaskCreated,
                by,
                json!({"task": task2, "group": group2, "root_message": root2,
                       "title": "Beta", "owner": owner.id, "assignee": bot2,
                       "tags": [], "needs": [], "state": "ready"}),
            )
            .at_version(2),
        );
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            by,
            json!({"task": task2, "state": "completed", "by": owner.id}),
        ));
        let list_input = |title: &str, items: Value| json!({"title": title, "items": items, "preserve_order": false});
        let task_item = |task: Id, group: Id, thread: Id, title: &str, state: &str| {
            json!({"kind": "task", "task": task, "group": group, "thread": thread,
                   "title": title, "state": state})
        };
        let thread_item = |group: Id, thread: Id, title: &str| json!({"kind": "thread", "group": group, "thread": thread, "title": title});
        for (message, input) in [
            (
                card_list,
                list_input(
                    "Cross group",
                    json!([
                        task_item(task1, group1, root1, "Alpha", "ready"),
                        task_item(task2, group2, root2, "Beta", "ready"),
                    ]),
                ),
            ),
            (
                card_hidden,
                list_input(
                    "Only archive",
                    json!([
                        task_item(task2, group2, root2, "Beta", "ready"),
                        thread_item(group2, root2, "Beta thread"),
                    ]),
                ),
            ),
            (
                card_list_total,
                json!({
                    "title": "Cross group total",
                    "items": [
                        task_item(task1, group1, root1, "Alpha", "ready"),
                        task_item(task2, group2, root2, "Beta", "ready"),
                    ],
                    "preserve_order": false,
                    "total_count": 9,
                }),
            ),
        ] {
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                by,
                json!({"message": message, "chat": group1, "text": "",
                       "card": {"kind": "task_list", "input": input}}),
            ));
        }
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            by,
            json!({"message": card_ref, "chat": group1, "text": "",
                   "card": {"kind": "task_ref", "input": {
                       "task": task2, "group": group2, "thread": root2,
                       "title": "Beta snapshot", "state": "ready"}}}),
        ));
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            by,
            json!({"message": card_ref_mention, "chat": group1, "text": "",
                   "card": {"kind": "task_ref", "input": {
                       "task": task_mention, "group": group1, "thread": root_mention,
                       "title": "Mention fallback", "state": "ready"}}}),
        ));
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            by,
            json!({"message": card_detail, "chat": group1, "text": "",
                   "card": {"kind": "task_detail", "input": {
                       "task": task1, "group": group1, "thread": root1,
                       "state": "in_progress",
                       "completed": [{"text": "Fact one"}, {"text": "Fact two"}],
                       "next_steps": [{"owner": "bot", "text": "Continue"}]}}}),
        ));
        space
            .record(Id::new(), "task-status:seed", drafts, json!({}))
            .await;
        Self {
            space,
            owner,
            member,
            group1,
            group2,
            root1,
            root2,
            task1,
            task2,
            card_list,
            card_list_total,
            card_hidden,
            card_ref,
            card_ref_mention,
            card_detail,
        }
    }

    fn card_message(messages: &[Value], id: Id) -> &Value {
        messages
            .iter()
            .find(|message| message["id"] == json!(id))
            .expect("card message is in the page")
    }
}

#[tokio::test]
async fn chat_read_hydrates_and_prunes_task_status_cards_by_container_permission() {
    let fixture = StatusSpace::open().await;
    let before = event_count(&fixture.space).await;

    let owner_messages = chat_read(&fixture.space, &fixture.owner, fixture.group1).await;
    let owner_list = StatusSpace::card_message(&owner_messages, fixture.card_list);
    assert_eq!(
        owner_list["card"]["input"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let owner_hydration = owner_list["task_status"].clone();
    assert_ne!(owner_hydration["hidden"], json!(true));
    assert_eq!(owner_hydration["items"].as_array().unwrap().len(), 2);
    let owner_items = owner_hydration["items"].as_array().unwrap();
    assert_eq!(owner_items[0]["task"], json!(fixture.task1));
    assert_eq!(owner_items[0]["state"], json!("ready"));
    assert_eq!(owner_items[0]["title"], json!("Alpha"));
    assert_eq!(owner_items[0]["group_name"], json!("Launch"));
    assert_eq!(owner_items[0]["group_bot_count"], json!(1));
    assert_eq!(owner_items[0]["assignee_name"], json!("Alpha Bot"));
    assert_eq!(owner_items[1]["task"], json!(fixture.task2));
    assert_eq!(owner_items[1]["state"], json!("completed"));
    assert_eq!(owner_items[1]["assignee_id"], Value::Null);

    let owner_ref = StatusSpace::card_message(&owner_messages, fixture.card_ref);
    assert_eq!(owner_ref["card"]["input"]["state"], json!("completed"));
    assert_eq!(
        owner_ref["task_status"]["items"][0]["task"],
        json!(fixture.task2)
    );
    assert_eq!(
        owner_ref["task_status"]["items"][0]["state"],
        json!("completed")
    );

    let owner_list_total = StatusSpace::card_message(&owner_messages, fixture.card_list_total);
    assert_eq!(owner_list_total["card"]["input"]["total_count"], json!(9));

    let owner_ref_mention = StatusSpace::card_message(&owner_messages, fixture.card_ref_mention);
    assert_eq!(
        owner_ref_mention["card"]["input"]["title"],
        json!("Mention fallback")
    );
    assert!(
        neha::record::TaskCardReference::from_json_value(&owner_ref_mention["card"]["input"])
            .is_ok(),
        "a bare-mention preview must not overwrite the persisted task_ref title"
    );

    let owner_detail = StatusSpace::card_message(&owner_messages, fixture.card_detail);
    assert_eq!(
        owner_detail["task_status"]["items"][0]["task"],
        json!(fixture.task1)
    );
    assert_eq!(
        owner_detail["task_status"]["items"][0]["thread"],
        json!(fixture.root1)
    );
    assert_eq!(
        owner_detail["task_status"]["items"][0]["state"],
        json!("ready")
    );

    // The member reads only Launch. Archive entries are pruned from both the
    // persisted-looking Card input and the hydration; a list with no readable
    // item hides, and an unreadable task_ref never leaks a live title or state.
    let member_messages = chat_read(&fixture.space, &fixture.member, fixture.group1).await;
    let member_list = StatusSpace::card_message(&member_messages, fixture.card_list);
    assert_eq!(
        member_list["card"]["input"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        member_list["card"]["input"]["items"][0]["task"],
        json!(fixture.task1)
    );
    assert_ne!(member_list["task_status"]["hidden"], json!(true));
    assert_eq!(
        member_list["task_status"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        member_list["task_status"]["items"][0]["task"],
        json!(fixture.task1)
    );
    assert_eq!(
        member_list["task_status"]["items"][0]["group_bot_count"],
        json!(0),
        "a member cannot use the owner's Bot, and the primary Bot must not inflate the count"
    );

    let member_list_total = StatusSpace::card_message(&member_messages, fixture.card_list_total);
    assert_eq!(
        member_list_total["card"]["input"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        member_list_total["card"]["input"]
            .get("total_count")
            .is_none(),
        "a pruned task_list must drop the cross-group total_count"
    );

    let member_hidden = StatusSpace::card_message(&member_messages, fixture.card_hidden);
    assert_eq!(member_hidden["card"]["input"]["items"], json!([]));
    assert_eq!(
        member_hidden["task_status"],
        json!({"items": [], "hidden": true})
    );

    let member_ref = StatusSpace::card_message(&member_messages, fixture.card_ref);
    assert_eq!(member_ref["card"]["input"]["title"], json!("Beta snapshot"));
    assert_eq!(member_ref["card"]["input"]["state"], json!("ready"));
    assert_eq!(member_ref["task_status"], Value::Null);

    assert_eq!(event_count(&fixture.space).await, before);
}

#[tokio::test]
async fn task_status_refresh_batches_targets_filters_permissions_and_bounds_the_request() {
    let fixture = StatusSpace::open().await;
    let before = event_count(&fixture.space).await;

    let owner = execute(
        &fixture.space,
        &fixture.owner,
        CommandCall::TaskStatusRefresh {
            tasks: Some(vec![fixture.task1, fixture.task2, fixture.task1]),
            threads: Some(vec![TaskStatusThreadTarget {
                group: fixture.group2,
                thread: fixture.root2,
            }]),
        },
    )
    .await
    .expect("owner refresh");
    let items = owner["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["kind"], json!("task"));
    assert_eq!(items[0]["task"], json!(fixture.task1));
    assert_eq!(items[1]["task"], json!(fixture.task2));
    assert_eq!(items[1]["state"], json!("completed"));
    assert_eq!(items[2]["kind"], json!("thread"));
    assert_eq!(items[2]["thread"], json!(fixture.root2));
    assert_eq!(items[2]["no_replies_yet"], json!(true));
    assert_eq!(items[2]["title"], json!("Beta thread"));

    let member = execute(
        &fixture.space,
        &fixture.member,
        CommandCall::TaskStatusRefresh {
            tasks: Some(vec![fixture.task1, fixture.task2]),
            threads: Some(vec![TaskStatusThreadTarget {
                group: fixture.group2,
                thread: fixture.root2,
            }]),
        },
    )
    .await
    .expect("member refresh");
    let items = member["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["task"], json!(fixture.task1));

    let too_many = execute(
        &fixture.space,
        &fixture.owner,
        CommandCall::TaskStatusRefresh {
            tasks: Some((0..41).map(|_| Id::new()).collect()),
            threads: None,
        },
    )
    .await
    .expect_err("more than 40 targets is refused");
    assert_eq!(too_many.code(), ErrorCode::InvalidArgument);
    assert_eq!(event_count(&fixture.space).await, before);
}

struct WaitCards {
    cred: Id,
    control: Id,
    question: Id,
    approval: Id,
    priority_cred: Id,
    priority_approval: Id,
    priority_question: Id,
}

struct WaitSpace {
    space: TestSpace,
    owner: crate::identity::Account,
    member: crate::identity::Account,
    group: Id,
    cards: WaitCards,
}

impl WaitSpace {
    async fn open() -> Self {
        let space = TestSpace::open().await;
        let owner = crate::identity::Account {
            id: Id::new(),
            ..account(true)
        };
        let member = crate::identity::Account {
            id: Id::new(),
            ..account(false)
        };
        let computer = Id::new();
        let bot = Id::new();
        let group = Id::new();
        let by = Author::User(owner.id);
        let mut drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                by,
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Bob", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": computer, "owner": owner.id, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": bot, "owner": owner.id, "name": "Scout", "computer": computer,
                       "chat": Id::new()}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                by,
                json!({"group": group, "owner": owner.id, "name": "Waits"}),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                by,
                json!({"group": group, "member": {"kind": "user", "id": member.id},
                       "added_by": owner.id}),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                by,
                json!({"group": group, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
            ),
        ];
        let roots: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let tasks: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let cards: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        for (index, root) in roots.iter().enumerate() {
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                by,
                json!({"message": root, "chat": group, "text": format!("Thread {index}")}),
            ));
            drafts.push(
                EventDraft::new(
                    EventKind::TaskCreated,
                    by,
                    json!({"task": tasks[index], "group": group, "root_message": root,
                           "title": format!("Task {index}"), "owner": owner.id, "assignee": bot,
                           "tags": [], "needs": [], "state": "ready"}),
                )
                .at_version(2),
            );
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                by,
                json!({"message": cards[index], "chat": group, "text": "",
                       "card": {"kind": "task_ref", "input": {
                           "task": tasks[index], "group": group, "thread": root,
                           "title": format!("Task {index}"), "state": "ready"}}}),
            ));
        }
        let queued = |run: Id, root: Id| {
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({"run": run, "chat": group, "bot": bot, "command": run,
                       "message": root, "settles_command": false, "origin": "board_task"}),
            )
            .acting(owner.id)
        };
        let started = |run: Id, root: Id| {
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({"run": run, "chat": group, "bot": bot, "command": run,
                       "message": root}),
            )
            .acting(owner.id)
        };
        let vault = |run: Id, request: Id, label: &str| {
            EventDraft::new(
                EventKind::VaultRequested,
                Author::Bot(bot),
                json!({
                    "request": request, "run": run, "chat": group, "bot": bot,
                    "acting": owner.id, "step": 1, "index": 0, "call": "call-vault",
                    "kind": "secret", "name": "site-api-key", "label": label,
                    "purpose": "Use it to call the site.", "replace": null,
                }),
            )
            .acting(owner.id)
        };
        let control = |run: Id, request: Id, text: &str| {
            EventDraft::new(
                EventKind::RunWaiting,
                Author::Bot(bot),
                json!({"run": run, "reason": "control_request", "text": text,
                       "request": request}),
            )
            .acting(owner.id)
        };
        let question = |run: Id, id: Id, message: Id, text: &str| {
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": message, "chat": group, "text": text, "run": run,
                        "card": {"kind": "question", "question": id,
                                 "input": {"text": text}},
                    }),
                )
                .acting(owner.id),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": id, "message": message, "run": run, "chat": group,
                        "bot": bot, "acting": owner.id, "step": 1, "index": 0,
                        "call": "call-question", "input": {"text": text},
                        "expires_at": "2030-01-01T00:00:00Z",
                    }),
                )
                .acting(owner.id),
            ]
        };
        let approval = |run: Id, id: Id, summary: &str| {
            EventDraft::new(
                EventKind::ApprovalRequested,
                Author::Bot(bot),
                json!({
                    "approval": id, "run": run, "bot": bot, "computer": computer,
                    "chat": group, "acting": owner.id, "action": Id::new(),
                    "index": 0, "step": 1, "call": "call-approval", "tool": "shell",
                    "arguments": {"command": "echo hi"}, "summary": summary,
                    "reason": "rule", "cautions": [],
                    "expires_at": "2030-01-01T00:00:00Z",
                }),
            )
            .acting(owner.id)
        };

        // One thread per wait kind, so each kind's summary and visibility can
        // be asserted directly.
        let run_cred = Id::new();
        drafts.push(queued(run_cred, roots[0]));
        drafts.push(started(run_cred, roots[0]));
        drafts.push(vault(run_cred, Id::new(), "Private API key"));

        let run_control = Id::new();
        drafts.push(queued(run_control, roots[1]));
        drafts.push(started(run_control, roots[1]));
        drafts.push(control(run_control, Id::new(), "Sign in to the bank"));

        let run_question = Id::new();
        drafts.push(queued(run_question, roots[2]));
        drafts.push(started(run_question, roots[2]));
        drafts.extend(question(run_question, Id::new(), Id::new(), "Ship Friday?"));

        let run_approval = Id::new();
        drafts.push(queued(run_approval, roots[3]));
        drafts.push(started(run_approval, roots[3]));
        drafts.push(approval(
            run_approval,
            Id::new(),
            "/home/ada/private/secret",
        ));

        // Priority: Credential outranks Control for the acting User; neither
        // is visible to another member.
        let run_priority_cred = Id::new();
        let run_priority_control = Id::new();
        drafts.push(queued(run_priority_cred, roots[4]));
        drafts.push(started(run_priority_cred, roots[4]));
        drafts.push(vault(run_priority_cred, Id::new(), "Priority credential"));
        drafts.push(queued(run_priority_control, roots[4]));
        drafts.push(started(run_priority_control, roots[4]));
        drafts.push(control(run_priority_control, Id::new(), "Priority control"));

        // Priority: Approval outranks Credential, Question, and Control.
        let run_pa_approval = Id::new();
        let run_pa_cred = Id::new();
        let run_pa_question = Id::new();
        let run_pa_control = Id::new();
        drafts.push(queued(run_pa_approval, roots[5]));
        drafts.push(started(run_pa_approval, roots[5]));
        drafts.push(approval(
            run_pa_approval,
            Id::new(),
            "/home/ada/private/priority",
        ));
        drafts.push(queued(run_pa_cred, roots[5]));
        drafts.push(started(run_pa_cred, roots[5]));
        drafts.push(vault(run_pa_cred, Id::new(), "Lower priority credential"));
        drafts.push(queued(run_pa_question, roots[5]));
        drafts.push(started(run_pa_question, roots[5]));
        drafts.extend(question(
            run_pa_question,
            Id::new(),
            Id::new(),
            "Lower priority question",
        ));
        drafts.push(queued(run_pa_control, roots[5]));
        drafts.push(started(run_pa_control, roots[5]));
        drafts.push(control(run_pa_control, Id::new(), "Lower priority control"));

        // Priority: Question outranks Control for every member.
        let run_pq_question = Id::new();
        let run_pq_control = Id::new();
        drafts.push(queued(run_pq_question, roots[6]));
        drafts.push(started(run_pq_question, roots[6]));
        drafts.extend(question(
            run_pq_question,
            Id::new(),
            Id::new(),
            "Question beats control",
        ));
        drafts.push(queued(run_pq_control, roots[6]));
        drafts.push(started(run_pq_control, roots[6]));
        drafts.push(control(run_pq_control, Id::new(), "Lower priority control"));

        space
            .record(Id::new(), "task-status:waits", drafts, json!({}))
            .await;
        Self {
            space,
            owner,
            member,
            group,
            cards: WaitCards {
                cred: cards[0],
                control: cards[1],
                question: cards[2],
                approval: cards[3],
                priority_cred: cards[4],
                priority_approval: cards[5],
                priority_question: cards[6],
            },
        }
    }
}

#[tokio::test]
async fn active_wait_hides_credential_and_control_from_other_members_and_keeps_priority() {
    let fixture = WaitSpace::open().await;
    let owner_messages = chat_read(&fixture.space, &fixture.owner, fixture.group).await;
    let member_messages = chat_read(&fixture.space, &fixture.member, fixture.group).await;
    let activity = |messages: &[Value], card: Id| {
        messages
            .iter()
            .find(|message| message["id"] == json!(card))
            .expect("card")["task_status"]["items"][0]["activity"]
            .clone()
    };
    let owner_wait = |card: Id| {
        owner_messages
            .iter()
            .find(|message| message["id"] == json!(card))
            .expect("owner card")["task_status"]["items"][0]["active_wait"]
            .clone()
    };
    let member_wait = |card: Id| {
        member_messages
            .iter()
            .find(|message| message["id"] == json!(card))
            .expect("member card")["task_status"]["items"][0]["active_wait"]
            .clone()
    };

    let owner_cred = owner_wait(fixture.cards.cred);
    assert_eq!(owner_cred["kind"], json!("credential"));
    assert_eq!(owner_cred["summary"], json!("Private API key"));
    assert_eq!(member_wait(fixture.cards.cred), Value::Null);
    assert_eq!(
        activity(&owner_messages, fixture.cards.cred),
        json!("waiting")
    );
    assert_ne!(
        activity(&member_messages, fixture.cards.cred),
        json!("waiting")
    );

    let owner_control = owner_wait(fixture.cards.control);
    assert_eq!(owner_control["kind"], json!("control"));
    assert_eq!(owner_control["summary"], json!("Sign in to the bank"));
    assert_eq!(member_wait(fixture.cards.control), Value::Null);
    assert_eq!(
        activity(&owner_messages, fixture.cards.control),
        json!("waiting")
    );
    assert_ne!(
        activity(&member_messages, fixture.cards.control),
        json!("waiting")
    );

    let owner_question = owner_wait(fixture.cards.question);
    assert_eq!(owner_question["kind"], json!("question"));
    assert_eq!(owner_question["summary"], json!("Ship Friday?"));
    assert_eq!(
        member_wait(fixture.cards.question)["kind"],
        json!("question")
    );

    let owner_approval = owner_wait(fixture.cards.approval);
    assert_eq!(owner_approval["kind"], json!("approval"));
    assert_eq!(owner_approval["summary"], json!("shell: echo hi"));
    assert!(
        !owner_approval["summary"]
            .as_str()
            .unwrap()
            .contains("/home/ada")
    );
    let member_approval = member_wait(fixture.cards.approval);
    assert_eq!(member_approval["kind"], json!("approval"));
    assert!(
        !member_approval["summary"]
            .as_str()
            .unwrap()
            .contains("/home/ada")
    );

    let owner_priority_cred = owner_wait(fixture.cards.priority_cred);
    assert_eq!(owner_priority_cred["kind"], json!("credential"));
    assert_eq!(owner_priority_cred["summary"], json!("Priority credential"));
    assert_eq!(member_wait(fixture.cards.priority_cred), Value::Null);
    assert_ne!(
        activity(&member_messages, fixture.cards.priority_cred),
        json!("waiting")
    );

    let owner_priority_approval = owner_wait(fixture.cards.priority_approval);
    assert_eq!(owner_priority_approval["kind"], json!("approval"));
    assert_eq!(owner_priority_approval["summary"], json!("shell: echo hi"));
    let member_priority_approval = member_wait(fixture.cards.priority_approval);
    assert_eq!(member_priority_approval["kind"], json!("approval"));
    assert!(
        !member_priority_approval["summary"]
            .as_str()
            .unwrap()
            .contains("/home/ada")
    );

    let owner_priority_question = owner_wait(fixture.cards.priority_question);
    assert_eq!(owner_priority_question["kind"], json!("question"));
    assert_eq!(
        owner_priority_question["summary"],
        json!("Question beats control")
    );
    let member_priority_question = member_wait(fixture.cards.priority_question);
    assert_eq!(member_priority_question["kind"], json!("question"));
    assert_eq!(
        activity(&member_messages, fixture.cards.priority_question),
        json!("waiting")
    );

    // Missing approval metadata falls back to the generic, non-sensitive label.
    assert_eq!(
        crate::commands::task_status::approval_wait_summary(None),
        "Approval"
    );
}
