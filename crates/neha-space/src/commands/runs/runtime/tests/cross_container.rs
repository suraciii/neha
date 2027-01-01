//! Runtime `task_list` cross-container reads and their fail-closed boundaries.

use super::*;

use neha::record::GroupRole;
use neha_loop::SpaceCall;
use neha_loop::run::Runtime as _;
use neha_loop::tools::TaskCall;
use neha_record::state::{
    BotView, CROSS_CONTAINER_GROUP_GUIDANCE, ChatView, NO_SUCH_READABLE_CONTAINER,
};

fn insert_primary(space: &TestSpace, owner: Id, computer: Id) -> (Id, Id, Id) {
    let primary = Id::new();
    let primary_chat = Id::new();
    let primary_run = Id::new();
    let mut state = space.plane.state.write().unwrap();
    let bot: BotView = serde_json::from_value(json!({
        "id": primary,
        "owner": owner,
        "name": "Neha",
        "computer": computer,
        "chat": primary_chat,
    }))
    .unwrap();
    state.bots.insert(primary, bot);
    let chat: ChatView = serde_json::from_value(json!({
        "id": primary_chat,
        "owner": owner,
        "bot": primary,
    }))
    .unwrap();
    state.chats.insert(primary_chat, chat);
    state.primary_bots.insert(owner, primary);
    let mut run = state.runs[&state
        .runs
        .keys()
        .copied()
        .next()
        .expect("the protocol fixture has a Run")]
        .clone();
    run.id = primary_run;
    run.bot = primary;
    run.chat = primary_chat;
    run.origin_attended = true;
    state.runs.insert(primary_run, run);
    (primary, primary_chat, primary_run)
}

async fn seed_group(space: &TestSpace, owner: Id, bot: Id, group: Id, task: Id, title: &str) {
    let root = Id::new();
    space
        .record(
            Id::new(),
            "task-list-group",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Tasks"}),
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
                    json!({"message": root, "chat": group, "text": title}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": root,
                        "owner": owner,
                        "title": title,
                        "state": "ready",
                    }),
                )
                .at_version(2),
            ],
            json!({}),
        )
        .await;
    let mut state = space.plane.state.write().unwrap();
    for member in &mut state.groups.get_mut(&group).unwrap().members {
        if member.member == (neha::record::GroupMemberRef::Bot { id: bot }) {
            member.role = GroupRole::Read;
        }
    }
}

#[tokio::test]
async fn task_list_reads_a_cross_container_group_with_a_read_role_and_fails_closed() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (_primary, _primary_chat, _primary_run) = insert_primary(&space, owner, computer);
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().origin_attended = true;
    }
    let group = Id::new();
    let task = Id::new();
    seed_group(&space, owner, bot, group, task, "Cross-container Task").await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let result = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: Some(group),
                activity: None,
                mine_only: false,
                states: Vec::new(),
                completed_since_hours: None,
                limit: 20,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        result.status,
        neha_computer::ActionStatus::Succeeded,
        "{result:?}"
    );
    let tasks: Value = serde_json::from_str(&result.output.text).unwrap();
    assert_eq!(tasks["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(tasks["tasks"][0]["task"], json!(task));
    assert_eq!(tasks["tasks"][0]["title"], json!("Cross-container Task"));

    // A missing target Group is an opaque refusal.
    let missing = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: Some(Id::new()),
                activity: None,
                mine_only: false,
                states: Vec::new(),
                completed_since_hours: None,
                limit: 20,
            }),
        )
        .await
        .unwrap();
    assert_eq!(missing.status, neha_computer::ActionStatus::Failed);
    assert_eq!(missing.error.as_deref(), Some(NO_SUCH_READABLE_CONTAINER));

    // Revoking the target Grant fails the next call closed.
    space
        .record(
            Id::new(),
            "revoke-task-list",
            vec![EventDraft::new(
                EventKind::GroupGrantRevoked,
                Author::User(owner),
                json!({
                    "group": group,
                    "principal": {"kind": "bot", "id": bot},
                }),
            )],
            json!({}),
        )
        .await;
    let revoked = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: Some(group),
                activity: None,
                mine_only: false,
                states: Vec::new(),
                completed_since_hours: None,
                limit: 20,
            }),
        )
        .await
        .unwrap();
    assert_eq!(revoked.status, neha_computer::ActionStatus::Failed);
    assert_eq!(revoked.error.as_deref(), Some(NO_SUCH_READABLE_CONTAINER));
}

#[tokio::test]
async fn task_list_lets_a_primary_bot_read_a_group_it_has_not_joined() {
    let (space, owner, computer, bot, _chat, run) = protocol_space().await;
    let (primary, primary_chat, primary_run) = insert_primary(&space, owner, computer);
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().origin_attended = true;
    }
    let group = Id::new();
    let task = Id::new();
    seed_group(&space, owner, bot, group, task, "Primary visible Task").await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, primary, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(
        &space,
        (owner, computer, primary, primary_chat, primary_run),
        inner,
        &groups,
    );
    rt.plane = Some(&space.plane);
    let result = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: Some(group),
                activity: None,
                mine_only: false,
                states: Vec::new(),
                completed_since_hours: None,
                limit: 20,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        result.status,
        neha_computer::ActionStatus::Succeeded,
        "{result:?}"
    );
    let tasks: Value = serde_json::from_str(&result.output.text).unwrap();
    assert_eq!(tasks["tasks"][0]["title"], json!("Primary visible Task"));
}

#[tokio::test]
async fn task_list_omitting_group_in_one_to_one_chat_reads_only_jointly_readable_containers() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (_primary, _primary_chat, _primary_run) = insert_primary(&space, owner, computer);
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().origin_attended = true;
    }
    let group = Id::new();
    let task = Id::new();
    seed_group(&space, owner, bot, group, task, "Visible Task").await;

    let hidden_group = Id::new();
    let hidden_root = Id::new();
    let hidden_task = Id::new();
    space
        .record(
            Id::new(),
            "task-list-hidden-group",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": hidden_group, "owner": owner, "name": "Hidden"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": hidden_root, "chat": hidden_group, "text": "Hidden"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": hidden_task,
                        "group": hidden_group,
                        "root_message": hidden_root,
                        "owner": owner,
                        "title": "Hidden Task",
                        "state": "ready",
                    }),
                )
                .at_version(2),
            ],
            json!({}),
        )
        .await;

    let archived_group = Id::new();
    let archived_task = Id::new();
    seed_group(
        &space,
        owner,
        bot,
        archived_group,
        archived_task,
        "Archived Task",
    )
    .await;
    space
        .record(
            Id::new(),
            "task-list-archived-group",
            vec![EventDraft::new(
                EventKind::GroupArchived,
                Author::User(owner),
                json!({"group": archived_group, "archived": true}),
            )],
            json!({}),
        )
        .await;

    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let result = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: None,
                activity: None,
                mine_only: false,
                states: Vec::new(),
                completed_since_hours: None,
                limit: 20,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        result.status,
        neha_computer::ActionStatus::Succeeded,
        "{result:?}"
    );
    let value: Value = serde_json::from_str(&result.output.text).unwrap();
    assert_eq!(value["total_count"], json!(1), "{value}");
    assert_eq!(value["truncated"], json!(false));
    assert_eq!(value["counts_by_state"]["backlog"], json!(1));
    let rows = value["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["task"], json!(task));
    assert_eq!(rows[0]["group_name"], json!("Tasks"));
}

#[tokio::test]
async fn task_list_omitting_group_without_cross_container_read_keeps_guidance() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let result = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: None,
                activity: None,
                mine_only: false,
                states: Vec::new(),
                completed_since_hours: None,
                limit: 20,
            }),
        )
        .await
        .unwrap();
    assert_eq!(result.status, neha_computer::ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some(CROSS_CONTAINER_GROUP_GUIDANCE)
    );
}

#[tokio::test]
async fn task_list_omitting_group_in_a_group_reads_only_the_current_container() {
    let (space, owner, computer, bot, _chat, run) = protocol_space().await;
    let group = Id::new();
    let task = Id::new();
    seed_group(&space, owner, bot, group, task, "Current Group Task").await;
    let other = Id::new();
    let other_task = Id::new();
    seed_group(&space, owner, bot, other, other_task, "Other Group Task").await;
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().chat = group;
    }
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, group, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let result = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: None,
                activity: None,
                mine_only: false,
                states: Vec::new(),
                completed_since_hours: None,
                limit: 20,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        result.status,
        neha_computer::ActionStatus::Succeeded,
        "{result:?}"
    );
    let value: Value = serde_json::from_str(&result.output.text).unwrap();
    assert_eq!(value["total_count"], json!(1), "{value}");
    assert_eq!(value["tasks"][0]["task"], json!(task));
}
