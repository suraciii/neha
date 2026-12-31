//! Runtime `task_list` cross-container reads and their fail-closed boundaries.

use super::*;

use neha::record::GroupRole;
use neha_loop::SpaceCall;
use neha_loop::run::Runtime as _;
use neha_loop::tools::TaskCall;
use neha_record::state::{BotView, ChatView, NO_SUCH_READABLE_CONTAINER};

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
    assert_eq!(tasks.as_array().unwrap().len(), 1);
    assert_eq!(tasks[0]["task"], json!(task));
    assert_eq!(tasks[0]["title"], json!("Cross-container Task"));

    // A missing target Group is an opaque refusal.
    let missing = rt
        .serve_on(
            None,
            Id::new(),
            SpaceCall::Task(TaskCall::List {
                group: Some(Id::new()),
                activity: None,
                mine_only: false,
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
    assert_eq!(tasks[0]["title"], json!("Primary visible Task"));
}
