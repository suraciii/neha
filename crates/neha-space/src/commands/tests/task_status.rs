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
    root_failed: Id,
    task1: Id,
    task2: Id,
    task_failed: Id,
    card_list: Id,
    card_list_total: Id,
    card_hidden: Id,
    card_ref: Id,
    card_ref_mention: Id,
    card_detail: Id,
    card_detail_cross: Id,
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
        let root_failed = Id::new();
        let root_mention = Id::new();
        let task1 = Id::new();
        let task2 = Id::new();
        let task_failed = Id::new();
        let task_mention = Id::new();
        let card_list = Id::new();
        let card_list_total = Id::new();
        let card_hidden = Id::new();
        let card_ref = Id::new();
        let card_ref_mention = Id::new();
        let card_detail = Id::new();
        let card_detail_cross = Id::new();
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
            json!({"message": root_failed, "chat": group2, "text": "Gamma thread"}),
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
        drafts.push(
            EventDraft::new(
                EventKind::TaskCreated,
                by,
                json!({"task": task_failed, "group": group2, "root_message": root_failed,
                       "title": "Gamma", "owner": owner.id, "assignee": bot2,
                       "tags": [], "needs": [], "state": "in_progress"}),
            )
            .at_version(2),
        );
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            by,
            json!({"task": task2, "state": "completed", "by": owner.id}),
        ));
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            by,
            json!({"task": task_failed, "state": "failed", "by": owner.id,
                   "reason": "Live failure"}),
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
        drafts.push(EventDraft::new(
            EventKind::MessageAdded,
            by,
            json!({"message": card_detail_cross, "chat": group1, "text": "",
            "card": {"kind": "task_detail", "input": {
                "task": task_failed, "group": group2, "thread": root_failed,
                "state": "failed",
                "completed": [{"text": "Cross-group fact"}],
                "next_steps": [{"owner": "user", "text": "Cross-group decision"}],
                "failure": {
                    "reason": "Cross-group failure",
                    "link": {"label": "Logs", "url": "https://example.com/logs"}
                }}}}),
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
            root_failed,
            task1,
            task2,
            task_failed,
            card_list,
            card_list_total,
            card_hidden,
            card_ref,
            card_ref_mention,
            card_detail,
            card_detail_cross,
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

    let owner_cross = StatusSpace::card_message(&owner_messages, fixture.card_detail_cross);
    assert_ne!(owner_cross["task_status"]["hidden"], json!(true));
    assert_eq!(
        owner_cross["task_status"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        owner_cross["task_status"]["items"][0]["task"],
        json!(fixture.task_failed)
    );
    assert_eq!(
        owner_cross["task_status"]["items"][0]["title"],
        json!("Gamma")
    );
    assert_eq!(
        owner_cross["task_status"]["items"][0]["group_name"],
        json!("Archive")
    );
    assert_eq!(
        owner_cross["task_status"]["items"][0]["state"],
        json!("failed")
    );
    assert_eq!(
        owner_cross["card"]["input"]["completed"][0]["text"],
        json!("Cross-group fact")
    );
    assert_eq!(
        owner_cross["card"]["input"]["next_steps"][0]["text"],
        json!("Cross-group decision")
    );
    assert_eq!(
        owner_cross["card"]["input"]["failure"]["reason"],
        json!("Cross-group failure")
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

    let member_detail = StatusSpace::card_message(&member_messages, fixture.card_detail);
    assert_ne!(member_detail["task_status"]["hidden"], json!(true));
    assert_eq!(
        member_detail["task_status"]["items"][0]["task"],
        json!(fixture.task1)
    );

    let member_cross = StatusSpace::card_message(&member_messages, fixture.card_detail_cross);
    assert_eq!(
        member_cross["task_status"],
        json!({"items": [], "hidden": true})
    );
    let member_cross_input = member_cross["card"]["input"].as_object().unwrap();
    assert_eq!(
        member_cross_input.get("task"),
        Some(&json!(fixture.task_failed))
    );
    assert_eq!(
        member_cross_input.get("group"),
        Some(&json!(fixture.group2))
    );
    assert_eq!(
        member_cross_input.get("thread"),
        Some(&json!(fixture.root_failed))
    );
    assert_eq!(member_cross_input.get("state"), Some(&json!("failed")));
    for key in ["completed", "next_steps", "failure"] {
        assert!(
            member_cross_input.get(key).is_none(),
            "an unreadable task_detail must clear {key}: {member_cross}"
        );
    }
    let serialized = member_cross.to_string();
    for secret in [
        "Cross-group fact",
        "Cross-group decision",
        "Cross-group failure",
        "Live failure",
        "Gamma",
        "Archive",
    ] {
        assert!(
            !serialized.contains(secret),
            "an unreadable task_detail must not leak {secret}: {serialized}"
        );
    }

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

async fn record_at(
    space: &TestSpace,
    label: &str,
    at: Timestamp,
    drafts: Vec<EventDraft>,
) -> Vec<neha::record::Event> {
    let appended = space
        .plane
        .store
        .append(AppendRequest::new(Id::new(), label.to_owned(), drafts).with_at(at))
        .await
        .unwrap();
    assert!(!appended.existing);
    appended.events
}

struct FactsSpace {
    space: TestSpace,
    owner: crate::identity::Account,
    member: crate::identity::Account,
    group: Id,
    card_archived: Id,
    card_wake_future: Id,
    card_wake_past: Id,
    card_summon: Id,
    card_dismissed: Id,
    card_active: Id,
    wake_future: Timestamp,
}

impl FactsSpace {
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
        let root_archived = Id::new();
        let root_wake_future = Id::new();
        let root_wake_past = Id::new();
        let root_summon = Id::new();
        let root_dismissed = Id::new();
        let root_active = Id::new();
        let task_archived = Id::new();
        let task_wake_future = Id::new();
        let task_wake_past = Id::new();
        let task_summon = Id::new();
        let task_dismissed = Id::new();
        let task_active = Id::new();
        let card_archived = Id::new();
        let card_wake_future = Id::new();
        let card_wake_past = Id::new();
        let card_summon = Id::new();
        let card_dismissed = Id::new();
        let card_active = Id::new();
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
                json!({"group": group, "owner": owner.id, "name": "Launch"}),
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
        for root in [
            root_archived,
            root_wake_future,
            root_wake_past,
            root_summon,
            root_dismissed,
            root_active,
        ] {
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                by,
                json!({"message": root, "chat": group, "text": "Thread root"}),
            ));
        }
        for (task, root, title, state) in [
            (task_archived, root_archived, "Archived task", "ready"),
            (
                task_wake_future,
                root_wake_future,
                "Future wake",
                "in_progress",
            ),
            (task_wake_past, root_wake_past, "Past wake", "in_progress"),
            (task_summon, root_summon, "Summoned task", "in_progress"),
            (
                task_dismissed,
                root_dismissed,
                "Dismissed task",
                "in_progress",
            ),
            (task_active, root_active, "Active task", "in_progress"),
        ] {
            drafts.push(
                EventDraft::new(
                    EventKind::TaskCreated,
                    by,
                    json!({"task": task, "group": group, "root_message": root,
                           "title": title, "owner": owner.id, "assignee": bot,
                           "tags": [], "needs": [], "state": state}),
                )
                .at_version(2),
            );
        }
        drafts.push(EventDraft::new(
            EventKind::TaskStateChanged,
            by,
            json!({"task": task_archived, "state": "completed", "by": owner.id}),
        ));
        drafts.push(EventDraft::new(
            EventKind::ThreadArchived,
            by,
            json!({"chat": group, "thread": root_archived, "archived": true, "source": "manual"}),
        ));
        for (card, task, root, title) in [
            (card_archived, task_archived, root_archived, "Archived task"),
            (
                card_wake_future,
                task_wake_future,
                root_wake_future,
                "Future wake",
            ),
            (card_wake_past, task_wake_past, root_wake_past, "Past wake"),
            (card_summon, task_summon, root_summon, "Summoned task"),
            (
                card_dismissed,
                task_dismissed,
                root_dismissed,
                "Dismissed task",
            ),
            (card_active, task_active, root_active, "Active task"),
        ] {
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                by,
                json!({"message": card, "chat": group, "text": "",
                       "card": {"kind": "task_ref", "input": {
                           "task": task, "group": group, "thread": root,
                           "title": title, "state": "ready"}}}),
            ));
        }
        space
            .record(Id::new(), "task-status:facts", drafts, json!({}))
            .await;
        let now = space.plane.expiry.clock().now();
        let wake_future =
            Timestamp::from_microseconds(now.as_microseconds() + 3_600_000_000).unwrap();
        let wake_past =
            Timestamp::from_microseconds(now.as_microseconds() - 3_600_000_000).unwrap();
        for (root, due_at) in [(root_wake_future, wake_future), (root_wake_past, wake_past)] {
            space
                .plane
                .store
                .deferred_wakes()
                .upsert_deferred_wake(neha_record::store::deferred_wake::DeferredWakeRow {
                    bot_id: bot,
                    chat_id: group,
                    thread_id: Some(root),
                    acting_user_id: owner.id,
                    origin_run_id: Id::new(),
                    origin_message_id: root,
                    origin_automation_id: None,
                    origin_attended: true,
                    externally_tainted: false,
                    reason: "Check CI".to_owned(),
                    due_at: Some(due_at),
                    consecutive_wakes: 0,
                    status: neha_record::store::deferred_wake::DeferredWakeStatus::Pending,
                    created_at: now,
                    updated_at: now,
                })
                .await
                .unwrap();
        }
        let summon_active = Id::new();
        let summon_dismissed = Id::new();
        let summon = |summon: Id, thread: Id, reason: &str| {
            EventDraft::new(
                EventKind::SummonAdded,
                Author::Bot(bot),
                json!({
                    "summon": summon,
                    "message": Id::new(),
                    "chat": group,
                    "thread": thread,
                    "bot": bot,
                    "run": Id::new(),
                    "acting": owner.id,
                    "kind": "decision",
                    "reason": reason,
                    "users": [owner.id],
                    "tasks": [],
                }),
            )
            .acting(owner.id)
        };
        space
            .record(
                Id::new(),
                "task-status:summons",
                vec![
                    summon(summon_active, root_summon, "Confirm launch"),
                    summon(summon_dismissed, root_dismissed, "Should I ship?"),
                    EventDraft::new(
                        EventKind::SummonDismissed,
                        by,
                        json!({"summon": summon_dismissed, "user": owner.id, "chat": group}),
                    ),
                ],
                json!({}),
            )
            .await;
        Self {
            space,
            owner,
            member,
            group,
            card_archived,
            card_wake_future,
            card_wake_past,
            card_summon,
            card_dismissed,
            card_active,
            wake_future,
        }
    }

    fn hydration(messages: &[Value], card: Id) -> &Value {
        &messages
            .iter()
            .find(|message| message["id"] == json!(card))
            .expect("card message")["task_status"]["items"][0]
    }
}

#[tokio::test]
async fn hydration_reports_archived_pending_wake_and_active_summon_facts() {
    let fixture = FactsSpace::open().await;
    let owner_messages = chat_read(&fixture.space, &fixture.owner, fixture.group).await;

    let archived = FactsSpace::hydration(&owner_messages, fixture.card_archived);
    assert_eq!(archived["archived"], json!(true));
    assert!(archived.get("next_wake_at").is_none());
    assert!(archived.get("has_active_summon").is_none());

    let active = FactsSpace::hydration(&owner_messages, fixture.card_active);
    assert!(active.get("archived").is_none());
    assert!(active.get("has_active_summon").is_none());

    let wake_future = FactsSpace::hydration(&owner_messages, fixture.card_wake_future);
    assert_eq!(
        serde_json::from_value::<Timestamp>(wake_future["next_wake_at"].clone()).unwrap(),
        fixture.wake_future
    );
    let wake_past = FactsSpace::hydration(&owner_messages, fixture.card_wake_past);
    assert!(wake_past.get("next_wake_at").is_none());

    let summoned = FactsSpace::hydration(&owner_messages, fixture.card_summon);
    assert_eq!(summoned["activity"], json!("idle"));
    assert_eq!(summoned["has_active_summon"], json!(true));
    assert_eq!(summoned["state_reason"], json!("Confirm launch"));
    assert!(
        summoned.get("active_wait").is_none(),
        "a soft summon is never hydrated as a native wait"
    );

    let dismissed = FactsSpace::hydration(&owner_messages, fixture.card_dismissed);
    assert!(dismissed.get("has_active_summon").is_none());
    assert!(dismissed.get("state_reason").is_none());

    let member_messages = chat_read(&fixture.space, &fixture.member, fixture.group).await;
    let member_summoned = FactsSpace::hydration(&member_messages, fixture.card_summon);
    assert!(
        member_summoned.get("has_active_summon").is_none(),
        "a summon targeted at the owner must not leak to another member"
    );
    assert!(member_summoned.get("state_reason").is_none());
    let member_archived = FactsSpace::hydration(&member_messages, fixture.card_archived);
    assert_eq!(member_archived["archived"], json!(true));
}

struct TaskListSpace {
    space: TestSpace,
    owner: crate::identity::Account,
    primary: Id,
    specialist: Id,
    group_a: Id,
    group_b: Id,
    board: Id,
    private_group: Id,
    archived_group: Id,
    task_needs: Id,
    task_running: Id,
    task_not_running: Id,
    task_completed_recent: Id,
    task_completed_old: Id,
    task_archived: Id,
    task_canceled: Id,
    task_board: Id,
    task_private: Id,
    task_archived_group: Id,
}

impl TaskListSpace {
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
        let specialist_computer = Id::new();
        let primary = Id::new();
        let specialist = Id::new();
        let group_a = Id::new();
        let group_b = Id::new();
        let board = Id::new();
        let private_group = Id::new();
        let archived_group = Id::new();
        let by = Author::User(owner.id);
        let member_by = Author::User(member.id);
        let mut drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                by,
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::UserJoined,
                member_by,
                json!({"display_name": "Bob", "is_admin": false}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": computer, "owner": owner.id, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": specialist_computer, "owner": owner.id, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": primary, "owner": owner.id, "name": "Neha",
                       "computer": computer, "chat": Id::new()}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": specialist, "owner": owner.id, "name": "Dev",
                       "computer": specialist_computer, "chat": Id::new()}),
            ),
            EventDraft::new(
                EventKind::UserPrimaryBotSet,
                by,
                json!({"user": owner.id, "bot": primary}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                by,
                json!({"group": group_a, "owner": owner.id, "name": "Launch"}),
            ),
            EventDraft::new(
                EventKind::GroupGrantSet,
                by,
                json!({"group": group_a, "principal": {"kind": "bot", "id": specialist},
                       "role": "post"}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                by,
                json!({"group": group_b, "owner": owner.id, "name": "Ops"}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                by,
                json!({"group": archived_group, "owner": owner.id, "name": "Old"}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                member_by,
                json!({"group": private_group, "owner": member.id, "name": "Private"}),
            ),
            EventDraft::new(
                EventKind::BoardCreated,
                by,
                json!({"board": board, "owner": owner.id, "name": "Board",
                       "claimants": [], "tags": [], "standalone": true}),
            ),
            EventDraft::new(
                EventKind::BoardGrantSet,
                by,
                json!({"board": board, "principal": {"kind": "bot", "id": specialist},
                       "role": "post"}),
            ),
        ];
        let task_created = |task: Id,
                            group: Id,
                            root: Id,
                            title: &str,
                            state: &str,
                            author: Author,
                            task_owner: Id| {
            EventDraft::new(
                EventKind::TaskCreated,
                author,
                json!({"task": task, "group": group, "root_message": root, "title": title,
                       "owner": task_owner, "assignee": specialist, "tags": [], "needs": [],
                       "state": state}),
            )
            .at_version(2)
        };
        let message = |message: Id, chat: Id, text: &str, author: Author| {
            EventDraft::new(
                EventKind::MessageAdded,
                author,
                json!({"message": message, "chat": chat, "text": text}),
            )
        };
        let state_changed = |task: Id, state: &str, reason: Option<&str>| {
            let mut data = json!({"task": task, "state": state, "by": owner.id, "source": "user"});
            if let Some(reason) = reason {
                data["reason"] = json!(reason);
            }
            EventDraft::new(EventKind::TaskStateChanged, by, data)
        };

        let task_needs = Id::new();
        let root_needs = Id::new();
        let task_failed = Id::new();
        let root_failed = Id::new();
        let task_running = Id::new();
        let root_running = Id::new();
        let task_not_running = Id::new();
        let root_not_running = Id::new();
        let task_backlog = Id::new();
        let root_backlog = Id::new();
        let task_completed_recent = Id::new();
        let root_completed_recent = Id::new();
        let task_completed_old = Id::new();
        let root_completed_old = Id::new();
        let task_archived = Id::new();
        let root_archived = Id::new();
        let task_canceled = Id::new();
        let root_canceled = Id::new();
        let task_b_failed = Id::new();
        let root_b_failed = Id::new();
        let task_board = Id::new();
        let root_board = Id::new();
        let task_private = Id::new();
        let root_private = Id::new();
        let task_archived_group = Id::new();
        let root_archived_group = Id::new();
        let run_running = Id::new();

        drafts.extend([
            message(root_needs, group_a, "Needs you", by),
            task_created(task_needs, group_a, root_needs, "Needs you", "ready", by, owner.id),
            state_changed(task_needs, "blocked", Some("Needs input")),
            message(root_failed, group_a, "Failed", by),
            task_created(task_failed, group_a, root_failed, "Failed", "in_progress", by, owner.id),
            state_changed(task_failed, "failed", None),
            message(root_running, group_a, "Running", by),
            task_created(task_running, group_a, root_running, "Running", "in_progress", by, owner.id),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(specialist),
                json!({"run": run_running, "chat": group_a, "bot": specialist,
                       "command": run_running, "message": root_running, "origin": "user"}),
            )
            .acting(owner.id),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(specialist),
                json!({"run": run_running, "chat": group_a, "bot": specialist,
                       "command": run_running, "message": root_running}),
            )
            .acting(owner.id),
            message(root_backlog, group_a, "Backlog", by),
            task_created(task_backlog, group_a, root_backlog, "Backlog", "ready", by, owner.id),
            message(root_completed_recent, group_a, "Done", by),
            task_created(task_completed_recent, group_a, root_completed_recent, "Done", "ready", by, owner.id),
            state_changed(task_completed_recent, "completed", None),
            message(root_archived, group_a, "Archived", by),
            task_created(task_archived, group_a, root_archived, "Archived", "ready", by, owner.id),
            state_changed(task_archived, "completed", None),
            EventDraft::new(
                EventKind::ThreadArchived,
                by,
                json!({"chat": group_a, "thread": root_archived, "archived": true, "source": "manual"}),
            ),
            message(root_canceled, group_a, "Canceled", by),
            task_created(task_canceled, group_a, root_canceled, "Canceled", "ready", by, owner.id),
            state_changed(task_canceled, "canceled", None),
            message(root_b_failed, group_b, "Ops failed", by),
            task_created(task_b_failed, group_b, root_b_failed, "Ops failed", "in_progress", by, owner.id),
            state_changed(task_b_failed, "failed", None),
            message(root_board, board, "Board task", by),
            task_created(task_board, board, root_board, "Board task", "ready", by, owner.id),
            message(root_private, private_group, "Private", member_by),
            task_created(task_private, private_group, root_private, "Private", "ready", member_by, member.id),
            message(root_archived_group, archived_group, "Old", by),
            task_created(task_archived_group, archived_group, root_archived_group, "Old", "ready", by, owner.id),
            EventDraft::new(
                EventKind::GroupArchived,
                by,
                json!({"group": archived_group, "archived": true}),
            ),
        ]);
        space
            .record(Id::new(), "task-list:base", drafts, json!({}))
            .await;

        let now = space.plane.expiry.clock().now();
        let old_at =
            Timestamp::from_microseconds(now.as_microseconds() - 48 * 3_600 * 1_000_000).unwrap();
        record_at(
            &space,
            "task-list:old",
            old_at,
            vec![
                message(root_not_running, group_a, "Stalled", by),
                task_created(
                    task_not_running,
                    group_a,
                    root_not_running,
                    "Stalled",
                    "in_progress",
                    by,
                    owner.id,
                ),
                message(root_completed_old, group_a, "Old done", by),
                task_created(
                    task_completed_old,
                    group_a,
                    root_completed_old,
                    "Old done",
                    "ready",
                    by,
                    owner.id,
                ),
                state_changed(task_completed_old, "completed", None),
            ],
        )
        .await;
        Self {
            space,
            owner,
            primary,
            specialist,
            group_a,
            group_b,
            board,
            private_group,
            archived_group,
            task_needs,
            task_running,
            task_not_running,
            task_completed_recent,
            task_completed_old,
            task_archived,
            task_canceled,
            task_board,
            task_private,
            task_archived_group,
        }
    }
}

#[tokio::test]
async fn task_list_cross_container_isolates_permissions_filters_time_and_counts() {
    let fixture = TaskListSpace::open().await;
    let store = fixture.space.plane.store.as_ref();
    let state = &fixture.space.plane.state;

    let full = cross_list(
        store,
        state,
        fixture.owner.id,
        fixture.primary,
        &[],
        None,
        20,
    )
    .await
    .expect("cross-container list succeeds");
    assert_eq!(full["total_count"], json!(10), "{full}");
    assert_eq!(full["truncated"], json!(false));
    assert_eq!(
        full["counts_by_state"],
        json!({
            "needs_you": 1,
            "failed": 2,
            "running": 1,
            "not_running": 1,
            "backlog": 2,
            "completed": 2,
        }),
        "{full}"
    );
    let rows = full["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 10);
    let find = |task: Id| rows.iter().find(|row| row["task"] == json!(task));
    assert_eq!(
        find(fixture.task_needs).unwrap()["group_name"],
        json!("Launch")
    );
    assert_eq!(
        find(fixture.task_board).unwrap()["group_name"],
        json!("Board")
    );
    assert_eq!(
        find(fixture.task_board).unwrap()["group"],
        json!(fixture.board)
    );
    assert!(find(fixture.task_canceled).is_some());
    assert_eq!(
        find(fixture.task_running).unwrap()["activity"],
        json!("running")
    );
    assert_eq!(
        find(fixture.task_not_running).unwrap()["activity"],
        json!("idle")
    );
    for excluded in [
        fixture.task_archived,
        fixture.task_private,
        fixture.task_archived_group,
    ] {
        assert!(find(excluded).is_none(), "excluded task leaked: {excluded}");
    }
    assert!(
        rows.iter()
            .all(|row| row["group"] != json!(fixture.private_group)
                && row["group"] != json!(fixture.archived_group)),
        "unauthorized or archived containers must not leak"
    );

    let specialist = cross_list(
        store,
        state,
        fixture.owner.id,
        fixture.specialist,
        &[],
        None,
        20,
    )
    .await
    .expect("specialist list succeeds");
    assert_eq!(specialist["total_count"], json!(9), "{specialist}");
    assert_eq!(
        specialist["counts_by_state"],
        json!({
            "needs_you": 1,
            "failed": 1,
            "running": 1,
            "not_running": 1,
            "backlog": 2,
            "completed": 2,
        })
    );
    let specialist_rows = specialist["tasks"].as_array().unwrap();
    assert!(
        specialist_rows
            .iter()
            .all(|row| row["group"] != json!(fixture.group_b))
    );
    assert!(
        specialist_rows
            .iter()
            .all(|row| row["group"] != json!(fixture.private_group))
    );

    // The completion window is absolute and independent of the Digest watermark.
    fixture
        .space
        .plane
        .store
        .set_digest_watermark(
            fixture.owner.id,
            Seq::from_i64(999_999).unwrap(),
            Timestamp::now(),
        )
        .await
        .unwrap();
    let recent = cross_list(
        store,
        state,
        fixture.owner.id,
        fixture.primary,
        &[],
        Some(24),
        20,
    )
    .await
    .expect("recent list succeeds");
    assert_eq!(recent["total_count"], json!(9), "{recent}");
    assert_eq!(recent["counts_by_state"]["completed"], json!(1));
    let recent_rows = recent["tasks"].as_array().unwrap();
    assert!(
        recent_rows
            .iter()
            .any(|row| row["task"] == json!(fixture.task_completed_recent))
    );
    assert!(
        recent_rows
            .iter()
            .all(|row| row["task"] != json!(fixture.task_completed_old))
    );

    let completed = cross_list(
        store,
        state,
        fixture.owner.id,
        fixture.primary,
        &[neha::record::TaskState::Completed],
        Some(24),
        20,
    )
    .await
    .expect("completed list succeeds");
    assert_eq!(completed["total_count"], json!(2), "{completed}");
    assert_eq!(completed["counts_by_state"]["completed"], json!(2));
    let completed_rows = completed["tasks"].as_array().unwrap();
    assert!(
        completed_rows
            .iter()
            .any(|row| row["task"] == json!(fixture.task_archived))
    );
    assert!(
        completed_rows
            .iter()
            .any(|row| row["task"] == json!(fixture.task_completed_recent))
    );
    assert!(
        completed_rows
            .iter()
            .all(|row| row["task"] != json!(fixture.task_completed_old))
    );

    let limited = cross_list(
        store,
        state,
        fixture.owner.id,
        fixture.primary,
        &[],
        None,
        2,
    )
    .await
    .expect("limited list succeeds");
    assert_eq!(limited["tasks"].as_array().unwrap().len(), 2);
    assert_eq!(limited["total_count"], json!(10));
    assert_eq!(limited["truncated"], json!(true));
    assert_eq!(
        limited["counts_by_state"], full["counts_by_state"],
        "counts summarize the filtered set before truncation"
    );
    // Truncation keeps the newest Tasks: the limited rows are the tail of the
    // full ascending order, and the oldest Tasks are the ones a limit drops.
    let ids = |rows: &[Value]| {
        rows.iter()
            .map(|row| row["task"].clone())
            .collect::<Vec<_>>()
    };
    let full_rows = full["tasks"].as_array().unwrap();
    let limited_rows = limited["tasks"].as_array().unwrap();
    assert_eq!(
        ids(limited_rows),
        ids(&full_rows[full_rows.len() - 2..]),
        "limit keeps the newest Tasks in ascending order"
    );
    assert!(
        limited_rows.iter().all(|row| {
            row["task"] != json!(fixture.task_completed_old)
                && row["task"] != json!(fixture.task_not_running)
        }),
        "the oldest Tasks are dropped first: {limited_rows:?}"
    );
    let newest = cross_list(
        store,
        state,
        fixture.owner.id,
        fixture.primary,
        &[],
        None,
        1,
    )
    .await
    .expect("newest list succeeds");
    assert_eq!(
        ids(newest["tasks"].as_array().unwrap()),
        ids(&full_rows[full_rows.len() - 1..]),
        "limit 1 keeps exactly the newest Task"
    );

    let single = crate::commands::list_from_bot(
        store,
        state,
        fixture.group_a,
        fixture.owner.id,
        fixture.primary,
        None,
        false,
        &[],
        Some(24),
        20,
    )
    .await
    .expect("single-container list succeeds");
    assert_eq!(single["total_count"], json!(7), "{single}");
    assert_eq!(single["counts_by_state"]["completed"], json!(1));
    assert_eq!(single["tasks"][0]["group_name"], json!("Launch"));
    let single_completed = crate::commands::list_from_bot(
        store,
        state,
        fixture.group_a,
        fixture.owner.id,
        fixture.primary,
        None,
        false,
        &[neha::record::TaskState::Completed],
        Some(24),
        20,
    )
    .await
    .expect("single-container completed list succeeds");
    assert_eq!(single_completed["total_count"], json!(2));
    assert!(
        single_completed["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["task"] == json!(fixture.task_archived))
    );
}

async fn cross_list(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    acting: Id,
    bot: Id,
    states: &[neha::record::TaskState],
    completed_since_hours: Option<u32>,
    limit: u32,
) -> Result<Value, crate::error::ApiError> {
    crate::commands::list_from_bot_cross_container(
        store,
        state,
        acting,
        bot,
        None,
        false,
        states,
        completed_since_hours,
        limit,
    )
    .await
}

/// A shared Group with three in-progress Tasks: one Thread waits on the
/// owner's Vault request, one on another member's, and one carries a soft
/// summon that asks the owner for a decision.
struct NeedsYouSpace {
    space: TestSpace,
    owner: crate::identity::Account,
    member: crate::identity::Account,
    bot: Id,
    group: Id,
    task_vault_owner: Id,
    task_vault_member: Id,
    task_summoned: Id,
}

impl NeedsYouSpace {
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
        let root_vault_owner = Id::new();
        let root_vault_member = Id::new();
        let root_summoned = Id::new();
        let task_vault_owner = Id::new();
        let task_vault_member = Id::new();
        let task_summoned = Id::new();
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
                json!({"group": group, "owner": owner.id, "name": "Launch"}),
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
        let in_progress = |task: Id, root: Id, title: &str| {
            EventDraft::new(
                EventKind::TaskCreated,
                by,
                json!({"task": task, "group": group, "root_message": root, "title": title,
                       "owner": owner.id, "assignee": bot, "tags": [], "needs": [],
                       "state": "in_progress"}),
            )
            .at_version(2)
        };
        // A Run waiting on a Vault request, acting as the member whose
        // request it is.
        let vault_wait = |run: Id, root: Id, acting: Id| {
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run, "chat": group, "bot": bot, "command": run,
                           "message": root, "settles_command": false, "origin": "board_task"}),
                )
                .acting(acting),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run, "chat": group, "bot": bot, "command": run,
                           "message": root}),
                )
                .acting(acting),
                EventDraft::new(
                    EventKind::VaultRequested,
                    Author::Bot(bot),
                    json!({"request": Id::new(), "run": run, "chat": group, "bot": bot,
                           "acting": acting, "step": 1, "index": 0, "call": "call-vault",
                           "kind": "secret", "name": "site-api-key", "label": "API key",
                           "purpose": "Call the site.", "replace": null}),
                )
                .acting(acting),
            ]
        };
        for (root, title) in [
            (root_vault_owner, "Owner vault"),
            (root_vault_member, "Member vault"),
            (root_summoned, "Summoned"),
        ] {
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                by,
                json!({"message": root, "chat": group, "text": title}),
            ));
        }
        drafts.push(in_progress(
            task_vault_owner,
            root_vault_owner,
            "Owner vault",
        ));
        drafts.extend(vault_wait(Id::new(), root_vault_owner, owner.id));
        drafts.push(in_progress(
            task_vault_member,
            root_vault_member,
            "Member vault",
        ));
        drafts.extend(vault_wait(Id::new(), root_vault_member, member.id));
        drafts.push(in_progress(task_summoned, root_summoned, "Summoned"));
        space
            .record(Id::new(), "task-list:needs-you", drafts, json!({}))
            .await;
        // The soft summon asks only the owner, and nothing follows it in the
        // Thread to answer it.
        space
            .record(
                Id::new(),
                "task-list:summon",
                vec![
                    EventDraft::new(
                        EventKind::SummonAdded,
                        Author::Bot(bot),
                        json!({
                            "summon": Id::new(),
                            "message": Id::new(),
                            "chat": group,
                            "thread": root_summoned,
                            "bot": bot,
                            "run": Id::new(),
                            "acting": owner.id,
                            "kind": "decision",
                            "reason": "Confirm launch",
                            "users": [owner.id],
                            "tasks": [],
                        }),
                    )
                    .acting(owner.id),
                ],
                json!({}),
            )
            .await;
        Self {
            space,
            owner,
            member,
            bot,
            group,
            task_vault_owner,
            task_vault_member,
            task_summoned,
        }
    }
}

/// Lists the Group through both `task_list` entry points and asserts they
/// agree, since they share one bucket rule.
async fn needs_you_list(
    store: &neha_record_sql::store::ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    group: Id,
    acting: Id,
    bot: Id,
) -> Value {
    let single = crate::commands::list_from_bot(
        store,
        state,
        group,
        acting,
        bot,
        None,
        false,
        &[],
        None,
        20,
    )
    .await
    .expect("single-container list succeeds");
    let cross = crate::commands::list_from_bot_cross_container(
        store,
        state,
        acting,
        bot,
        None,
        false,
        &[],
        None,
        20,
    )
    .await
    .expect("cross-container list succeeds");
    assert_eq!(
        single["counts_by_state"], cross["counts_by_state"],
        "both entry points share one bucket rule"
    );
    single
}

#[tokio::test]
async fn task_list_needs_you_counts_only_the_viewers_waits_and_soft_summons() {
    let fixture = NeedsYouSpace::open().await;
    let store = fixture.space.plane.store.as_ref();
    let state = &fixture.space.plane.state;

    let owner = needs_you_list(store, state, fixture.group, fixture.owner.id, fixture.bot).await;
    assert_eq!(owner["total_count"], json!(3), "{owner}");
    assert_eq!(
        owner["counts_by_state"],
        json!({
            "needs_you": 2,
            "failed": 0,
            "running": 1,
            "not_running": 0,
            "backlog": 0,
            "completed": 0,
        }),
        "the owner's own Vault request and the summon aimed at them need them"
    );
    let owner_rows = owner["tasks"].as_array().unwrap();
    let row = |task: Id| {
        owner_rows
            .iter()
            .find(|row| row["task"] == json!(task))
            .expect("task row")
    };
    assert_eq!(row(fixture.task_vault_owner)["activity"], json!("waiting"));
    // The row keeps its baseline live fields; only the bucket is scoped to
    // the viewer.
    assert_eq!(row(fixture.task_vault_member)["activity"], json!("waiting"));
    assert_eq!(
        row(fixture.task_vault_member)["waiting_kind"],
        json!("credential")
    );
    assert_eq!(row(fixture.task_summoned)["activity"], json!("idle"));

    let member = needs_you_list(store, state, fixture.group, fixture.member.id, fixture.bot).await;
    assert_eq!(
        member["counts_by_state"],
        json!({
            "needs_you": 1,
            "failed": 0,
            "running": 2,
            "not_running": 0,
            "backlog": 0,
            "completed": 0,
        }),
        "another member's Vault request is theirs to answer, and the owner's summon is not"
    );
}
