//! Cross-container reads from a 1:1 Chat, shared-container guards, and the
//! Primary Bot's shared-group management boundary.

use super::super::fixtures::TestSpace;
use super::test_support::run_log_for;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin};
use neha_loop::tools::{
    GroupReadCall, GroupSearchCall, LibraryKind, LibrarySearchCall, MemoryCall, SelfContainerCall,
    SpaceManagementCall,
};
use neha_record::state::{
    AutomationView, CROSS_CONTAINER_GROUP_GUIDANCE, NO_SUCH_READABLE_CONTAINER,
    SHARED_CROSS_CONTAINER_REFUSAL, SOLO_CROSS_CONTAINER_REFUSAL,
};
use serde_json::{Value, json};

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

struct CrossSpace {
    space: TestSpace,
    owner: Id,
    bob: Id,
    specialist: Id,
    primary: Id,
    specialist_chat: Id,
    primary_chat: Id,
    bob_chat: Id,
    specialist_run: Id,
    primary_run: Id,
    bob_run: Id,
    dev_group: Id,
    shared_group: Id,
    archived_group: Id,
    board: Id,
    owner_private: Id,
    untracked: Id,
    tracked: Id,
    task: Id,
    shared_page: Id,
    private_page: Id,
}

async fn seed() -> CrossSpace {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let bob = Id::new();
    let computer = Id::new();
    let specialist = Id::new();
    let primary = Id::new();
    let specialist_chat = Id::new();
    let primary_chat = Id::new();
    let bob_chat = Id::new();
    let specialist_run = Id::new();
    let primary_run = Id::new();
    let bob_run = Id::new();
    let dev_group = Id::new();
    let shared_group = Id::new();
    let archived_group = Id::new();
    let board = Id::new();
    let owner_private = Id::new();
    let untracked = Id::new();
    let tracked = Id::new();
    let task = Id::new();
    let shared_page = Id::new();
    let private_page = Id::new();
    let file = Id::new();
    let mut drafts = vec![
        draft(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        draft(
            EventKind::UserJoined,
            Author::User(bob),
            json!({"display_name": "Bob", "is_admin": false}),
        ),
        draft(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "sharing": "shared",
                "space": true,
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": specialist,
                "owner": owner,
                "name": "Dev",
                "computer": computer,
                "chat": specialist_chat,
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": primary,
                "owner": owner,
                "name": "Neha",
                "computer": computer,
                "chat": primary_chat,
            }),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": specialist_chat, "owner": owner, "bot": specialist}),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": primary_chat, "owner": owner, "bot": primary}),
        ),
        draft(
            EventKind::BotAccessChanged,
            Author::User(owner),
            json!({
                "bot": specialist,
                "access": {"kind": "named", "users": [bob]},
            }),
        ),
        draft(
            EventKind::ChatCreated,
            Author::User(bob),
            json!({"chat": bob_chat, "owner": bob, "bot": specialist}),
        ),
        draft(
            EventKind::RunQueued,
            Author::Bot(specialist),
            json!({
                "run": specialist_run,
                "chat": specialist_chat,
                "bot": specialist,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(specialist),
            json!({
                "run": specialist_run,
                "chat": specialist_chat,
                "bot": specialist,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunQueued,
            Author::Bot(primary),
            json!({
                "run": primary_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunStarted,
            Author::Bot(primary),
            json!({
                "run": primary_run,
                "chat": primary_chat,
                "bot": primary,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(owner),
        draft(
            EventKind::RunQueued,
            Author::Bot(specialist),
            json!({
                "run": bob_run,
                "chat": bob_chat,
                "bot": specialist,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(bob),
        draft(
            EventKind::RunStarted,
            Author::Bot(specialist),
            json!({
                "run": bob_run,
                "chat": bob_chat,
                "bot": specialist,
                "command": Id::new(),
                "message": Id::new(),
            }),
        )
        .acting(bob),
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": dev_group, "owner": owner, "name": "neha-dev"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": dev_group,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::GroupCanvasSaved,
            Author::User(owner),
            json!({
                "group": dev_group,
                "revision": 1,
                "content": "# Dev Canvas\nship the release\n",
            }),
        ),
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": shared_group, "owner": owner, "name": "team-sync"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": shared_group,
                "principal": {"kind": "user", "id": bob},
                "role": "read",
            }),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": shared_group,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": archived_group, "owner": owner, "name": "old-project"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": archived_group,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::GroupArchived,
            Author::User(owner),
            json!({"group": archived_group, "archived": true}),
        ),
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": owner_private, "owner": owner, "name": "owner-only"}),
        ),
        draft(
            EventKind::GroupGrantSet,
            Author::User(owner),
            json!({
                "group": owner_private,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::BoardCreated,
            Author::User(owner),
            json!({
                "board": board,
                "owner": owner,
                "name": "launch-board",
                "claimants": [specialist],
                "tags": [],
                "standalone": true,
            }),
        ),
        draft(
            EventKind::BoardGrantSet,
            Author::User(owner),
            json!({
                "board": board,
                "principal": {"kind": "bot", "id": specialist},
                "role": "post",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": untracked, "chat": dev_group, "text": "untracked topic alpha"}),
        ),
        draft(
            EventKind::MessageAdded,
            Author::Bot(specialist),
            json!({
                "message": Id::new(),
                "chat": dev_group,
                "reply_to": untracked,
                "text": "reply about alpha",
            }),
        )
        .acting(owner),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": tracked, "chat": dev_group, "text": "tracked root beta"}),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": Id::new(),
                "chat": dev_group,
                "reply_to": tracked,
                "text": "reply beta",
            }),
        ),
        draft(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task,
                "group": dev_group,
                "root_message": tracked,
                "owner": owner,
                "title": "Ship release",
                "state": "ready",
                "assignee": specialist,
            }),
        )
        .at_version(2),
        draft(
            EventKind::FileAdded,
            Author::Bot(specialist),
            json!({
                "file": file,
                "chat": dev_group,
                "name": "spec.md",
                "media_type": "text/markdown",
                "size": 12,
                "sha256": "b".repeat(64),
            }),
        )
        .acting(owner),
        draft(
            EventKind::PageCreated,
            Author::Bot(specialist),
            json!({
                "page": shared_page,
                "owner": owner,
                "bot": specialist,
                "source_chat": shared_group,
                "title": "Shared Spec",
            }),
        )
        .acting(owner),
        draft(
            EventKind::PageSaved,
            Author::Bot(specialist),
            json!({
                "page": shared_page,
                "version": 1,
                "sha256": "c".repeat(64),
                "size": 12,
                "media_type": "text/html",
            }),
        )
        .acting(owner),
        draft(
            EventKind::PageCreated,
            Author::Bot(specialist),
            json!({
                "page": private_page,
                "owner": owner,
                "bot": specialist,
                "source_chat": shared_group,
                "title": "Private Spec",
            }),
        )
        .acting(owner),
        draft(
            EventKind::PageSaved,
            Author::Bot(specialist),
            json!({
                "page": private_page,
                "version": 1,
                "sha256": "d".repeat(64),
                "size": 12,
                "media_type": "text/html",
            }),
        )
        .acting(owner),
        draft(
            EventKind::PageAccessChanged,
            Author::User(owner),
            json!({
                "page": private_page,
                "previous": {"kind": "group"},
                "access": {"kind": "owner_only"},
            }),
        ),
    ];
    drafts.push(draft(
        EventKind::MessageAdded,
        Author::User(owner),
        json!({"message": Id::new(), "chat": shared_group, "text": "shared sync note"}),
    ));
    space
        .record(Id::new(), "cross-container-seed", drafts, json!({}))
        .await;
    {
        let mut state = space.plane.state.write().unwrap();
        state.primary_bots.insert(owner, primary);
        for run in [specialist_run, primary_run, bob_run] {
            state.runs.get_mut(&run).unwrap().origin_attended = true;
        }
        for member in &mut state.groups.get_mut(&dev_group).unwrap().members {
            if member.member == (neha::record::GroupMemberRef::Bot { id: specialist }) {
                member.role = neha::record::GroupRole::Read;
            }
        }
    }
    CrossSpace {
        space,
        owner,
        bob,
        specialist,
        primary,
        specialist_chat,
        primary_chat,
        bob_chat,
        specialist_run,
        primary_run,
        bob_run,
        dev_group,
        shared_group,
        archived_group,
        board,
        owner_private,
        untracked,
        tracked,
        task,
        shared_page,
        private_page,
    }
}

async fn ask(space: &TestSpace, run: Id, request: &MemoryCall) -> Value {
    let scope = {
        let state = space.plane.state.read().unwrap();
        neha_bot::run::HistoryScope::for_run(&state, run).unwrap()
    };
    let mcp = neha_bot::run::McpCatalog::build(Vec::new());
    let (text, _) = neha_bot::run::answer(
        space.plane.store.backend(),
        &space.plane.state,
        &scope,
        &mcp,
        request,
    )
    .await
    .unwrap();
    serde_json::from_str(&text).unwrap_or_else(|_| json!({"refusal": text}))
}

async fn offered(
    space: &TestSpace,
    bot: Id,
    acting: Id,
    chat: Id,
    run: Id,
) -> neha_bot::run::OfferedTools {
    super::super::offered_tools(
        &space.plane.state,
        space.plane.store.backend(),
        crate::config::SecurityPolicy::default(),
        &space.plane.oauth,
        &space.plane.config.mcp.oauth_clients,
        Some(&space.plane.mcp_tools),
        &space.plane.secrets,
        bot,
        acting,
        false,
        space.plane.solo_local(),
        neha_bot::run::ScreenOffer::NONE,
        Some(chat),
        Some(run),
        None,
        None,
        0,
        false,
    )
    .await
}

#[tokio::test]
async fn a_specialist_in_one_to_one_chat_reads_its_own_containers_without_load_tools() {
    let fx = seed().await;
    let offered = offered(
        &fx.space,
        fx.specialist,
        fx.owner,
        fx.specialist_chat,
        fx.specialist_run,
    )
    .await;
    let names: Vec<&str> = offered
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    for required in [
        neha_loop::tools::LIST_MY_GROUPS,
        neha_loop::tools::GROUP_READ,
        neha_loop::tools::GROUP_SEARCH,
        neha_loop::tools::CANVAS_READ,
        neha_loop::tools::TASK_LIST,
        neha_loop::tools::LIBRARY_SEARCH,
    ] {
        assert!(
            names.contains(&required),
            "{required} is offered directly: {names:?}"
        );
    }
    for removed in [
        neha_loop::tools::HANDOFF_TO_BOT,
        neha_loop::tools::CANVAS_EDIT,
        neha_loop::tools::TASK_CREATE,
        neha_loop::tools::TASK_ATTACH,
        neha_loop::tools::TASK_SET_STATE,
        neha_loop::tools::TASK_PLAN,
        neha_loop::tools::TASK_RELEASE,
        neha_loop::tools::TASK_FAIL,
    ] {
        assert!(
            !names.contains(&removed),
            "{removed} stays out of a 1:1 Chat"
        );
    }
    assert!(
        offered
            .mcp
            .resolve(neha_loop::tools::LIST_MY_GROUPS)
            .is_none(),
        "list_my_groups is direct and not duplicated in the containers group"
    );
    let guidance = ask(
        &fx.space,
        fx.specialist_run,
        &MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await;
    assert_eq!(guidance, json!({"refusal": CROSS_CONTAINER_GROUP_GUIDANCE}));
    let loaded = offered.mcp.load(&neha_loop::tools::LoadToolsCall {
        tools: vec![neha_loop::tools::CREATE_GROUP.to_owned()],
        ..Default::default()
    });
    let loaded: Value = serde_json::from_str(&loaded.text).unwrap();
    assert_eq!(loaded["loaded"], json!([neha_loop::tools::CREATE_GROUP]));

    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let listed = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(listed["truncated"], json!(false));
    let entries = listed["groups"].as_array().unwrap();
    let dev = entries
        .iter()
        .find(|entry| entry["group"] == json!(fx.dev_group))
        .expect("the readable Group is listed");
    assert_eq!(dev["my_role"], json!("read"));
    assert_eq!(dev["archived"], json!(false));
    assert_eq!(dev["is_shared"], json!(false));
    assert_eq!(dev["task_count"], json!(1));
    let shared = entries
        .iter()
        .find(|entry| entry["group"] == json!(fx.shared_group))
        .expect("the shared Group is listed");
    assert_eq!(shared["my_role"], json!("post"));
    assert_eq!(shared["is_shared"], json!(true));
    let board = entries
        .iter()
        .find(|entry| entry["group"] == json!(fx.board))
        .expect("the readable Board is listed");
    assert_eq!(board["kind"], json!("board"));
    assert!(
        entries
            .iter()
            .all(|entry| entry["group"] != json!(fx.archived_group)),
        "archived containers are hidden by default"
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry["group"] == json!(fx.owner_private)
                && entry["my_role"] == json!("post")),
        "the owner's private Group with the Bot is listed for the owner"
    );
    let with_archived = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::ListMyGroups {
            include_archived: true,
        },
    )
    .await
    .unwrap();
    assert!(
        with_archived["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["group"] == json!(fx.archived_group)
                && entry["archived"] == json!(true)),
        "include_archived exposes archived containers"
    );

    let threads = ask(
        &fx.space,
        fx.specialist_run,
        &MemoryCall::GroupRead(GroupReadCall {
            group: Some(fx.dev_group),
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await;
    let rows = threads["threads"].as_array().unwrap();
    let tracked = rows
        .iter()
        .find(|row| row["thread"] == json!(fx.tracked))
        .expect("the Task Thread is listed");
    assert_eq!(tracked["task"], json!(fx.task));
    assert_eq!(tracked["task_state"], json!("ready"));
    assert_eq!(tracked["task_title"], json!("Ship release"));
    let untracked = rows
        .iter()
        .find(|row| row["thread"] == json!(fx.untracked))
        .expect("a plain Thread without a Task is listed");
    assert!(untracked.get("task").is_none());

    let thread = ask(
        &fx.space,
        fx.specialist_run,
        &MemoryCall::GroupRead(GroupReadCall {
            group: Some(fx.dev_group),
            thread: Some(fx.untracked),
            limit: 20,
            before: None,
        }),
    )
    .await;
    assert_eq!(thread["messages"].as_array().unwrap().len(), 2);
    assert_eq!(
        thread["messages"][0]["text"],
        json!("untracked topic alpha")
    );

    let searched = ask(
        &fx.space,
        fx.specialist_run,
        &MemoryCall::GroupSearch(GroupSearchCall {
            group: Some(fx.dev_group),
            terms: vec!["ship".to_owned()],
            limit: 10,
        }),
    )
    .await;
    assert_eq!(searched["canvas"]["revision"], json!(1));
    assert!(
        searched["canvas"]["snippet"]
            .as_str()
            .unwrap()
            .contains("ship")
    );
    let message_search = ask(
        &fx.space,
        fx.specialist_run,
        &MemoryCall::GroupSearch(GroupSearchCall {
            group: Some(fx.dev_group),
            terms: vec!["alpha".to_owned()],
            limit: 10,
        }),
    )
    .await;
    assert!(
        message_search["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["thread"] == json!(fx.untracked)),
        "the Group search also finds Messages: {message_search}"
    );

    let canvas_call = neha_loop::RecordedCall {
        call: "canvas-call".to_owned(),
        tool: neha_loop::tools::CANVAS_READ.to_owned(),
        server: None,
        tool_name: None,
        arguments: json!({}),
        refused: None,
    };
    let canvas = neha_bot::run::canvas::answer(
        &log,
        1,
        &canvas_call,
        &MemoryCall::CanvasRead {
            group: Some(fx.dev_group),
        },
    )
    .await
    .unwrap();
    let canvas: Value = serde_json::from_str(&canvas.text).unwrap();
    assert_eq!(canvas["revision"], json!(1));
    assert!(
        canvas["content"]
            .as_str()
            .unwrap()
            .contains("ship the release")
    );

    let library = ask(
        &fx.space,
        fx.specialist_run,
        &MemoryCall::LibrarySearch(LibrarySearchCall {
            group: Some(fx.shared_group),
            query: String::new(),
            kind: LibraryKind::All,
            limit: 20,
        }),
    )
    .await;
    let library_rows = library.as_array().expect("a library answer is an array");
    assert!(
        library_rows
            .iter()
            .any(|row| row["id"] == json!(fx.shared_page)),
        "the shared Page is visible: {library}"
    );
    assert!(
        library_rows
            .iter()
            .all(|row| row["id"] != json!(fx.private_page)),
        "the OwnerOnly Page is hidden in a shared Group: {library}"
    );

    let page = fx
        .space
        .plane
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 500)
        .await
        .unwrap();
    assert!(
        !page
            .events
            .iter()
            .any(|event| event.kind == EventKind::ActionStarted),
        "the record reads wake no Computer action"
    );
    let _ = fx.board;
}

#[tokio::test]
async fn a_primary_bot_lists_non_task_threads_in_a_group_it_has_not_joined() {
    let fx = seed().await;
    let threads = ask(
        &fx.space,
        fx.primary_run,
        &MemoryCall::GroupRead(GroupReadCall {
            group: Some(fx.dev_group),
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await;
    let rows = threads["threads"].as_array().unwrap();
    assert!(
        rows.iter().any(|row| row["thread"] == json!(fx.untracked)),
        "the Primary Bot sees a plain Thread it has not joined: {threads}"
    );
    let searched = ask(
        &fx.space,
        fx.primary_run,
        &MemoryCall::GroupSearch(GroupSearchCall {
            group: Some(fx.dev_group),
            terms: vec!["beta".to_owned()],
            limit: 10,
        }),
    )
    .await;
    assert!(
        searched["matches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["thread"] == json!(fx.tracked)),
        "the Primary Bot searches the unjoined Group: {searched}"
    );
    let offered = offered(
        &fx.space,
        fx.primary,
        fx.owner,
        fx.primary_chat,
        fx.primary_run,
    )
    .await;
    let names: Vec<&str> = offered
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert!(names.contains(&neha_loop::tools::GROUP_READ));
    assert!(
        !names.contains(&neha_loop::tools::LIST_MY_GROUPS),
        "the Primary Bot already has space_list_groups"
    );
}

#[tokio::test]
async fn a_shared_bot_sees_only_bobs_intersection_and_never_the_containers_group() {
    let fx = seed().await;
    let log = run_log_for(&fx.space, (fx.bob, fx.specialist, fx.bob_chat, fx.bob_run));
    let listed = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
    )
    .await
    .unwrap();
    let entries = listed["groups"].as_array().unwrap();
    assert_eq!(
        entries.len(),
        1,
        "only Bob's shared Group is visible: {listed}"
    );
    assert_eq!(entries[0]["group"], json!(fx.shared_group));
    assert_eq!(entries[0]["my_role"], json!("post"));
    assert_eq!(entries[0]["is_shared"], json!(true));

    for request in [
        MemoryCall::GroupRead(GroupReadCall {
            group: Some(fx.owner_private),
            thread: None,
            limit: 20,
            before: None,
        }),
        MemoryCall::GroupSearch(GroupSearchCall {
            group: Some(fx.owner_private),
            terms: vec!["alpha".to_owned()],
            limit: 10,
        }),
        MemoryCall::LibrarySearch(LibrarySearchCall {
            group: Some(fx.owner_private),
            query: String::new(),
            kind: LibraryKind::All,
            limit: 20,
        }),
    ] {
        let answer = ask(&fx.space, fx.bob_run, &request).await;
        assert_eq!(
            answer,
            json!({"refusal": NO_SUCH_READABLE_CONTAINER}),
            "Bob gets the opaque refusal"
        );
    }
    let canvas_call = neha_loop::RecordedCall {
        call: "bob-canvas".to_owned(),
        tool: neha_loop::tools::CANVAS_READ.to_owned(),
        server: None,
        tool_name: None,
        arguments: json!({}),
        refused: None,
    };
    let canvas = neha_bot::run::canvas::answer(
        &log,
        1,
        &canvas_call,
        &MemoryCall::CanvasRead {
            group: Some(fx.owner_private),
        },
    )
    .await
    .unwrap();
    assert_eq!(canvas.text, NO_SUCH_READABLE_CONTAINER);

    let offered = offered(&fx.space, fx.specialist, fx.bob, fx.bob_chat, fx.bob_run).await;
    assert!(
        !offered.mcp.has_containers_group(),
        "the containers write group stays owner-only"
    );
    for write in [
        neha_loop::tools::CREATE_GROUP,
        neha_loop::tools::CREATE_BOARD,
        neha_loop::tools::CREATE_TASK,
        neha_loop::tools::PRESENT_ACTION,
    ] {
        assert!(offered.mcp.resolve(write).is_none(), "{write} stays hidden");
    }
    let error = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::CreateGroup(neha_loop::tools::SelfCreateGroupArguments {
            name: "bob-group".to_owned(),
            description: None,
            canvas: None,
        }),
    )
    .await
    .expect_err("a shared Bot cannot create containers");
    assert_eq!(error.code(), neha::error::ErrorCode::Forbidden);
}

#[tokio::test]
async fn an_owner_schedule_reads_cross_container_and_watchers_are_refused() {
    let fx = seed().await;
    let work = Id::new();
    let schedule_run = Id::new();
    let watch_run = Id::new();
    let webhook_run = Id::new();
    let process_run = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        let template = state.runs[&fx.specialist_run].clone();
        state.automation.insert(
            work,
            AutomationView {
                work,
                bot: fx.specialist,
                conversation: fx.specialist_chat,
                creator: fx.owner,
                name: "Daily".to_owned(),
                trigger: neha::record::AutomationTrigger::Schedule(
                    neha::record::AutomationSchedule {
                        at: None,
                        every_seconds: Some(300),
                        daily: None,
                        weekly: None,
                        monthly: None,
                        workdays: None,
                    },
                ),
                prompt: "check".to_owned(),
                prompt_author: Some(fx.owner),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: neha::seq::Seq::from_i64(1).unwrap(),
                trigger_generation: 0,
                last_failed_run: None,
                fingerprint: None,
                can_manage: None,
                workday_calendar_known: None,
                webhook_secret_configured: false,
                webhook_queued_count: 0,
            },
        );
        let mut schedule = template.clone();
        schedule.id = schedule_run;
        schedule.origin = RunOrigin::Automation;
        schedule.origin_automation = Some(work);
        schedule.external_taint = Some(false);
        state.runs.insert(schedule_run, schedule);

        let mut watch = template.clone();
        watch.id = watch_run;
        watch.origin = RunOrigin::Automation;
        watch.origin_automation = Some(work);
        watch.external_taint = Some(false);
        state.runs.insert(watch_run, watch);
        let mut webhook = template.clone();
        webhook.id = webhook_run;
        webhook.origin = RunOrigin::Automation;
        webhook.origin_automation = Some(work);
        webhook.external_taint = Some(false);
        state.runs.insert(webhook_run, webhook);
        let mut process = template;
        process.id = process_run;
        process.origin = RunOrigin::ProcessEvent;
        process.external_taint = Some(false);
        state.runs.insert(process_run, process);
    }
    let read = MemoryCall::GroupRead(GroupReadCall {
        group: Some(fx.dev_group),
        thread: None,
        limit: 20,
        before: None,
    });
    let allowed = ask(&fx.space, schedule_run, &read).await;
    assert!(
        allowed["threads"].as_array().is_some(),
        "the OwnerSchedule reads its Group: {allowed}"
    );
    // Change the Automation trigger to a Watcher and Webhook and prove both fail.
    for trigger in [
        neha::record::AutomationTrigger::Watch(neha::record::AutomationWatch {
            command: "true".to_owned(),
            every_seconds: 60,
        }),
        neha::record::AutomationTrigger::Webhook(neha::record::AutomationWebhook::default()),
    ] {
        {
            let mut state = fx.space.plane.state.write().unwrap();
            state.automation.get_mut(&work).unwrap().trigger = trigger;
        }
        let refused = ask(&fx.space, schedule_run, &read).await;
        assert_eq!(
            refused,
            json!({"refusal": NO_SUCH_READABLE_CONTAINER}),
            "a non-Schedule Automation never crosses containers"
        );
    }
    for run in [watch_run, webhook_run, process_run] {
        let refused = ask(&fx.space, run, &read).await;
        assert_eq!(
            refused,
            json!({"refusal": NO_SUCH_READABLE_CONTAINER}),
            "a Watcher, Webhook, or ProcessEvent Run never crosses containers"
        );
    }
}

#[tokio::test]
async fn threaded_containers_refuse_cross_container_reads_and_shared_groups_guard_primary_management()
 {
    let fx = seed().await;
    let solo_group = Id::new();
    let solo_run = Id::new();
    let shared_run = Id::new();
    let other = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        // A solo Group with the specialist Bot; another Group is the target.
        state.groups.insert(
            solo_group,
            serde_json::from_value(json!({
                "id": solo_group,
                "owner": fx.owner,
                "name": "Solo",
                "members": [
                    {"member": {"kind": "user", "id": fx.owner}, "role": "manage"},
                    {"member": {"kind": "bot", "id": fx.specialist}, "role": "post"},
                ],
            }))
            .unwrap(),
        );
        let template = state.runs[&fx.specialist_run].clone();
        let mut solo = template.clone();
        solo.id = solo_run;
        solo.chat = solo_group;
        state.runs.insert(solo_run, solo);
        let mut shared = template;
        shared.id = shared_run;
        shared.chat = fx.shared_group;
        state.runs.insert(shared_run, shared);
        state.groups.insert(
            other,
            serde_json::from_value(json!({
                "id": other,
                "owner": fx.owner,
                "name": "Other",
                "members": [
                    {"member": {"kind": "user", "id": fx.owner}, "role": "manage"},
                    {"member": {"kind": "bot", "id": fx.specialist}, "role": "post"},
                ],
            }))
            .unwrap(),
        );
    }
    let request = MemoryCall::GroupRead(GroupReadCall {
        group: Some(other),
        thread: None,
        limit: 20,
        before: None,
    });
    let shared_refusal = ask(&fx.space, shared_run, &request).await;
    assert_eq!(
        shared_refusal,
        json!({"refusal": SHARED_CROSS_CONTAINER_REFUSAL})
    );
    {
        let state = fx.space.plane.state.read().unwrap();
        let scope = neha_bot::run::HistoryScope::for_run(&state, shared_run).unwrap();
        assert_eq!(
            neha_bot::run::recheck_call(&state, &scope, &request, None),
            Err(SHARED_CROSS_CONTAINER_REFUSAL.to_owned())
        );
    }
    let solo_refusal = ask(&fx.space, solo_run, &request).await;
    assert_eq!(
        solo_refusal,
        json!({"refusal": SOLO_CROSS_CONTAINER_REFUSAL})
    );

    // D5: a Primary Bot in a shared Group cannot read other containers or
    // Space-wide overviews, while the current shared Group and its Bot and
    // Computer lists stay usable.
    let primary_log = run_log_for(
        &fx.space,
        (fx.owner, fx.primary, fx.primary_chat, fx.primary_run),
    );
    let shared_primary_run = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        let mut run = state.runs[&fx.primary_run].clone();
        run.id = shared_primary_run;
        run.chat = fx.shared_group;
        state.runs.insert(shared_primary_run, run);
    }
    let mut shared_primary_log = run_log_for(
        &fx.space,
        (fx.owner, fx.primary, fx.primary_chat, fx.primary_run),
    );
    shared_primary_log.run = shared_primary_run;
    shared_primary_log.chat = fx.shared_group;
    let tool = |call: SpaceManagementCall| {
        crate::commands::management::tool(&fx.space.plane, &shared_primary_log, Id::new(), call)
    };
    for call in [
        SpaceManagementCall::ListGroups,
        SpaceManagementCall::ListBoards,
        SpaceManagementCall::AttentionSummary,
        SpaceManagementCall::ReadBoard(neha_loop::tools::ReadBoardArguments {
            board: fx.dev_group,
            include_canvas: Some(true),
        }),
        SpaceManagementCall::ReadContext(neha_loop::tools::ReadContextArguments {
            board: fx.dev_group,
            thread: Some(fx.untracked),
            page: None,
            tail: Some(10),
            before_seq: None,
        }),
    ] {
        let error = tool(call.clone())
            .await
            .expect_err("a shared Group refuses cross-container management reads");
        assert_eq!(error.code(), neha::error::ErrorCode::Forbidden, "{call:?}");
    }
    let current = tool(SpaceManagementCall::ReadBoard(
        neha_loop::tools::ReadBoardArguments {
            board: fx.shared_group,
            include_canvas: Some(true),
        },
    ))
    .await
    .expect("the current shared Group itself stays readable");
    assert_eq!(current["board"]["kind"], json!("group"));
    tool(SpaceManagementCall::ListBots)
        .await
        .expect("space_list_bots stays available in a shared Group");
    tool(SpaceManagementCall::ListComputers)
        .await
        .expect("space_list_computers stays available in a shared Group");
    let private_read = crate::commands::management::tool(
        &fx.space.plane,
        &primary_log,
        Id::new(),
        SpaceManagementCall::ReadBoard(neha_loop::tools::ReadBoardArguments {
            board: fx.owner_private,
            include_canvas: Some(true),
        }),
    )
    .await
    .expect("a 1:1 Primary Bot still reads a solo private Group");
    assert_eq!(private_read["board"]["kind"], json!("group"));
}

#[tokio::test]
async fn mid_query_revocation_and_subagents_fail_closed_and_archives_stay_readable() {
    let fx = seed().await;
    let scope = {
        let state = fx.space.plane.state.read().unwrap();
        neha_bot::run::HistoryScope::for_run(&state, fx.specialist_run).unwrap()
    };
    let read = MemoryCall::GroupRead(GroupReadCall {
        group: Some(fx.dev_group),
        thread: None,
        limit: 20,
        before: None,
    });
    {
        let state = fx.space.plane.state.read().unwrap();
        assert_eq!(
            neha_bot::run::recheck_call(&state, &scope, &read, None),
            Ok(())
        );
    }
    let archived = ask(
        &fx.space,
        fx.specialist_run,
        &MemoryCall::GroupRead(GroupReadCall {
            group: Some(fx.archived_group),
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await;
    assert!(
        archived["threads"].is_array(),
        "an archived container stays readable: {archived}"
    );

    // Revoke the target Grant: the write-lock recheck, Canvas read, and
    // Subagent path all fail closed.
    fx.space
        .record(
            Id::new(),
            "revoke-dev",
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(fx.owner),
                json!({
                    "group": fx.dev_group,
                    "principal": {"kind": "bot", "id": fx.specialist},
                }),
            )],
            json!({}),
        )
        .await;
    {
        let state = fx.space.plane.state.read().unwrap();
        assert_eq!(
            neha_bot::run::recheck_call(&state, &scope, &read, None),
            Err(NO_SUCH_READABLE_CONTAINER.to_owned()),
            "the write-lock recheck sees the revoked target Grant and answers the opaque refusal"
        );
    }
    let refused = ask(&fx.space, fx.specialist_run, &read).await;
    assert_eq!(refused, json!({"refusal": NO_SUCH_READABLE_CONTAINER}));
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let canvas_call = neha_loop::RecordedCall {
        call: "revoked-canvas".to_owned(),
        tool: neha_loop::tools::CANVAS_READ.to_owned(),
        server: None,
        tool_name: None,
        arguments: json!({}),
        refused: None,
    };
    let canvas = neha_bot::run::canvas::answer(
        &log,
        2,
        &canvas_call,
        &MemoryCall::CanvasRead {
            group: Some(fx.dev_group),
        },
    )
    .await
    .unwrap();
    assert_eq!(canvas.text, NO_SUCH_READABLE_CONTAINER);

    // Restore the Grant, then make the Run a Subagent: it gets no tools and
    // cannot resolve any cross-container target.
    fx.space
        .record(
            Id::new(),
            "restore-dev",
            vec![draft(
                EventKind::GroupGrantSet,
                Author::User(fx.owner),
                json!({
                    "group": fx.dev_group,
                    "principal": {"kind": "bot", "id": fx.specialist},
                    "role": "post",
                }),
            )],
            json!({}),
        )
        .await;
    let subagent_run = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        let mut run = state.runs[&fx.specialist_run].clone();
        run.id = subagent_run;
        run.subagent = Some(Id::new());
        state.runs.insert(subagent_run, run);
    }
    let offered = offered(
        &fx.space,
        fx.specialist,
        fx.owner,
        fx.specialist_chat,
        subagent_run,
    )
    .await;
    let names: Vec<&str> = offered
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    for hidden in [
        neha_loop::tools::GROUP_READ,
        neha_loop::tools::GROUP_SEARCH,
        neha_loop::tools::CANVAS_READ,
        neha_loop::tools::TASK_LIST,
        neha_loop::tools::LIST_MY_GROUPS,
    ] {
        assert!(!names.contains(&hidden), "a Subagent never gets {hidden}");
    }
    let subagent_answer = ask(&fx.space, subagent_run, &read).await;
    assert_eq!(
        subagent_answer,
        json!({"refusal": NO_SUCH_READABLE_CONTAINER})
    );
    let log = run_log_for(
        &fx.space,
        (fx.owner, fx.specialist, fx.specialist_chat, subagent_run),
    );
    let error = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
    )
    .await
    .expect_err("a Subagent cannot list containers");
    assert_eq!(error.code(), neha::error::ErrorCode::Forbidden);
    assert_eq!(
        error.test_message(),
        crate::commands::runs::self_containers::LIST_MY_GROUPS_GATE_REFUSAL
    );
}

#[tokio::test]
async fn list_my_groups_caps_at_one_hundred_and_reports_truncated() {
    let fx = seed().await;
    {
        let mut state = fx.space.plane.state.write().unwrap();
        let template = state.groups[&fx.dev_group].clone();
        for index in 0..120 {
            let id = Id::new();
            let mut view = template.clone();
            view.id = id;
            view.name = format!("group-{index:03}");
            view.members = vec![
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::User { id: fx.owner },
                    added_by: None,
                    role: neha::record::GroupRole::Manage,
                    subscription: None,
                },
                neha_record::state::GroupMemberView {
                    member: neha::record::GroupMemberRef::Bot { id: fx.specialist },
                    added_by: None,
                    role: neha::record::GroupRole::Read,
                    subscription: None,
                },
            ];
            state.groups.insert(id, view);
        }
    }
    let log = run_log_for(
        &fx.space,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
    );
    let listed = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(listed["truncated"], json!(true));
    assert_eq!(listed["groups"].as_array().unwrap().len(), 100);
}

#[tokio::test]
async fn replay_keeps_the_guidance_refusal_for_a_group_read_without_a_target() {
    let fx = seed().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let call = neha_loop::RecordedCall {
        call: "call-1".to_owned(),
        tool: neha_loop::tools::GROUP_READ.to_owned(),
        server: None,
        tool_name: None,
        arguments: json!({}),
        refused: None,
    };
    let request = MemoryCall::GroupRead(GroupReadCall {
        group: None,
        thread: None,
        limit: 20,
        before: None,
    });
    let mut recorder = super::test_support::vault_recorder(
        &fx.space,
        &model,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
        vec![call.clone()],
    );
    let output = neha_loop::Recorder::memory(&mut recorder, 1, &call, &request)
        .await
        .unwrap();
    assert_eq!(output.text, CROSS_CONTAINER_GROUP_GUIDANCE);
}

#[tokio::test]
async fn replay_refuses_a_1to1_group_read_revoked_mid_query() {
    let fx = seed().await;
    let model = crate::commands::bot_ports::BareModelClient(
        neha_model_client::ModelClient::new(crate::config::SecurityPolicy::default()).unwrap(),
    );
    let call = neha_loop::RecordedCall {
        call: "call-mid-query".to_owned(),
        tool: neha_loop::tools::GROUP_READ.to_owned(),
        server: None,
        tool_name: None,
        arguments: json!({"group": fx.dev_group}),
        refused: None,
    };
    let request = MemoryCall::GroupRead(GroupReadCall {
        group: Some(fx.dev_group),
        thread: None,
        limit: 20,
        before: None,
    });
    let mut recorder = super::test_support::vault_recorder(
        &fx.space,
        &model,
        (
            fx.owner,
            fx.specialist,
            fx.specialist_chat,
            fx.specialist_run,
        ),
        vec![call.clone()],
    );
    let pause = neha_bot::run::journal::replay_pause::pause_for_test(fx.specialist);
    let memory = neha_loop::Recorder::memory(&mut recorder, 1, &call, &request);
    tokio::pin!(memory);
    tokio::select! {
        _ = &mut memory => panic!("the history query reached the write-lock recheck"),
        () = pause.reached() => {}
    }
    // Revoke the target Grant after the query read its rows and before the
    // write-lock recheck decides whether they may commit.
    fx.space
        .record(
            Id::new(),
            "revoke-mid-query",
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(fx.owner),
                json!({
                    "group": fx.dev_group,
                    "principal": {"kind": "bot", "id": fx.specialist},
                }),
            )],
            json!({}),
        )
        .await;
    pause.release();
    let output = memory.await.unwrap();
    assert_eq!(
        output.text, NO_SUCH_READABLE_CONTAINER,
        "a 1:1 target revoked mid-query answers the opaque target refusal, not the closed-Chat text"
    );
}

#[tokio::test]
async fn group_read_thread_list_fails_closed_when_grant_revoked_after_sql_reads() {
    let fx = seed().await;
    let scope = {
        let state = fx.space.plane.state.read().unwrap();
        neha_bot::run::HistoryScope::for_run(&state, fx.specialist_run).unwrap()
    };
    let mcp = neha_bot::run::McpCatalog::build(Vec::new());
    let request = MemoryCall::GroupRead(GroupReadCall {
        group: Some(fx.dev_group),
        thread: None,
        limit: 20,
        before: None,
    });
    let pause = neha_bot::run::pause_thread_list_after_sql_for_test(fx.specialist_run);
    let call = neha_bot::run::answer(
        fx.space.plane.store.backend(),
        &fx.space.plane.state,
        &scope,
        &mcp,
        &request,
    );
    tokio::pin!(call);
    tokio::select! {
        _ = &mut call => panic!("group_read thread_list must reach the post-SQL ACL pause"),
        () = pause.reached() => {}
    }
    // Revoke the target Grant after SQL reads finished and before thread_list
    // reads live Run signals or formats the answer.
    fx.space
        .record(
            Id::new(),
            "revoke-after-sql-thread-list",
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(fx.owner),
                json!({
                    "group": fx.dev_group,
                    "principal": {"kind": "bot", "id": fx.specialist},
                }),
            )],
            json!({}),
        )
        .await;
    pause.release();
    let (answer, _) = call.await.unwrap();
    assert_eq!(
        answer, NO_SUCH_READABLE_CONTAINER,
        "thread_list must fail closed with the opaque target refusal after post-SQL revocation"
    );
}

#[tokio::test]
async fn an_active_schedule_loses_cross_container_reads_and_group_listing_after_web_fetch() {
    let fx = seed().await;
    let work = Id::new();
    let schedule_run = Id::new();
    {
        let mut state = fx.space.plane.state.write().unwrap();
        state.automation.insert(
            work,
            AutomationView {
                work,
                bot: fx.specialist,
                conversation: fx.specialist_chat,
                creator: fx.owner,
                name: "Daily".to_owned(),
                trigger: neha::record::AutomationTrigger::Schedule(
                    neha::record::AutomationSchedule {
                        at: None,
                        every_seconds: Some(300),
                        daily: None,
                        weekly: None,
                        monthly: None,
                        workdays: None,
                    },
                ),
                prompt: "check".to_owned(),
                prompt_author: Some(fx.owner),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: neha::seq::Seq::from_i64(1).unwrap(),
                trigger_generation: 0,
                last_failed_run: None,
                fingerprint: None,
                can_manage: None,
                workday_calendar_known: None,
                webhook_secret_configured: false,
                webhook_queued_count: 0,
            },
        );
        let mut schedule = state.runs[&fx.specialist_run].clone();
        schedule.id = schedule_run;
        schedule.origin = RunOrigin::Automation;
        schedule.origin_attended = false;
        schedule.origin_automation = Some(work);
        schedule.external_taint = None;
        state.runs.insert(schedule_run, schedule);
    }

    let read = MemoryCall::GroupRead(GroupReadCall {
        group: Some(fx.dev_group),
        thread: None,
        limit: 20,
        before: None,
    });
    let allowed = ask(&fx.space, schedule_run, &read).await;
    assert!(
        allowed["threads"].as_array().is_some(),
        "a clean active Schedule reads its Group: {allowed}"
    );
    let log = run_log_for(
        &fx.space,
        (fx.owner, fx.specialist, fx.specialist_chat, schedule_run),
    );
    let listed = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
    )
    .await
    .expect("a clean active Schedule lists its Groups");
    assert!(
        listed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["group"] == json!(fx.dev_group)),
        "the readable Group is listed before external taint: {listed}"
    );

    // Record a finished web_fetch action on the active Schedule Run.
    let action = Id::new();
    fx.space
        .record(
            Id::new(),
            "schedule-web-fetch",
            vec![
                draft(
                    EventKind::ActionStarted,
                    Author::Bot(fx.specialist),
                    json!({
                        "run": schedule_run,
                        "step": 1,
                        "action": action,
                        "tool": neha::tool::WEB_FETCH,
                        "arguments": {"url": "https://example.com"},
                    }),
                )
                .acting(fx.owner),
                draft(
                    EventKind::ActionFinished,
                    Author::Bot(fx.specialist),
                    json!({
                        "run": schedule_run,
                        "step": 1,
                        "action": action,
                        "tool": neha::tool::WEB_FETCH,
                        "status": "succeeded",
                        "output": "external content",
                    }),
                )
                .acting(fx.owner),
            ],
            json!({}),
        )
        .await;

    let refused = ask(&fx.space, schedule_run, &read).await;
    assert_eq!(
        refused,
        json!({"refusal": NO_SUCH_READABLE_CONTAINER}),
        "an active Schedule tainted mid-run by web_fetch cannot read other containers"
    );
    let error = crate::commands::runs::self_containers::execute(
        &fx.space.plane,
        &log,
        Id::new(),
        SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
    )
    .await
    .expect_err("an externally tainted active Schedule cannot list Groups");
    assert_eq!(error.code(), neha::error::ErrorCode::Forbidden);
}
