//! Bot tests kept in the Space layer while they need app fixtures or infrastructure.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin};
use neha::seq::Seq;
use neha_loop::tools::{
    GroupReadCall, GroupSearchCall, MemoryCall, ReadHistoryCall, SearchHistoryCall,
};
use neha_record::store::background::{BackgroundProcessRow, BackgroundProcessStatus};
use serde_json::{Value, json};

use crate::commands::fixtures::TestSpace;
use crate::home::Home;
use neha_bot::process_events::owner_key;
use neha_bot::run::process_wake::{ENDED_WAKE_TAG, WakeKind, WakeOutcome, enqueue, wake_command};
use neha_bot::run::{
    HistoryScope, McpCatalog, THREAD_PREVIEW_BYTES_FOR_TEST, answer, chat_closed_refusal_for_test,
    group_refusal_for_test,
};
use neha_record::state::{LocalTrustTier, SharedState, State};
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store};

fn history_scope() -> HistoryScope {
    HistoryScope {
        run: Id::new(),
        chat: Id::new(),
        bot: Id::new(),
        acting: Id::new(),
        group: false,
        cutoff: Seq::from_i64(100).unwrap(),
    }
}

#[tokio::test]
async fn a_lost_group_reads_no_recorded_result() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let state = SharedState::from_state(State::default());
    let mut scope = history_scope();
    scope.group = true;
    let request = MemoryCall::ReadHistory(ReadHistoryCall::Result {
        call: "call-0".to_owned(),
        offset: 0,
        limit: 64,
    });
    let mcp = McpCatalog::build(Vec::new());

    let answer = answer(store.backend().as_ref(), &state, &scope, &mcp, &request)
        .await
        .unwrap();

    assert_eq!(answer.0, group_refusal_for_test());
    store.close().await.unwrap();
}

#[tokio::test]
async fn a_deleted_group_fails_closed_even_when_messages_remain_in_the_store() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Arc::new(Store::open(&home).await.unwrap());
    let projected = store.open_projected().await.unwrap();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let run = Id::new();
    let message = Id::new();
    let events = vec![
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
                "workspace": "/tmp/harbor",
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
                "chat": Id::new(),
            }),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Harbor"}),
        ),
        EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": message,
                "chat": group,
                "text": "retained harbor secret",
            }),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": group,
                "bot": bot,
                "command": Id::new(),
                "message": message,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::GroupDeleted,
            Author::User(owner),
            json!({
                "group": group,
                "deleted_by": owner,
                "members": [owner],
                "was_public": false,
            }),
        ),
    ];
    projected
        .append(AppendRequest::new(
            Id::new(),
            "history:deleted-group",
            events,
        ))
        .await
        .unwrap();
    // `GroupDeleted` removes `state.groups[group]` while `messages`
    // and `state.runs[run]` remain: `HistoryScope::for_run` + `answer`
    // must still fail closed rather than falling into the 1:1 Chat branch.
    let state = projected.shared_state();
    let scope = HistoryScope::for_run(&state.read().unwrap(), run).unwrap();
    assert!(!scope.group);
    let request = MemoryCall::SearchHistory(SearchHistoryCall {
        terms: vec!["harbor".to_owned()],
        thread: None,
        author: None,
        since: None,
        until: None,
        before_seq: None,
        limit: 10,
    });
    let mcp = McpCatalog::build(Vec::new());

    let (reply, _) = answer(store.backend().as_ref(), &state, &scope, &mcp, &request)
        .await
        .unwrap();
    assert_eq!(reply, chat_closed_refusal_for_test());
    assert!(!reply.contains("retained harbor secret"));
    drop(projected);
}

/// A Group with two Threads, a File, and one completed Board Task.
struct GroupSpace {
    _directory: tempfile::TempDir,
    projected: Arc<ProjectedStore>,
    state: SharedState,
    group: Id,
    owner: Id,
    member: Id,
    bot: Id,
    root: Id,
    other_root: Id,
    task: Id,
    /// The cursor after the Messages and before the Task.
    cutoff: Seq,
}

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

async fn group_space() -> GroupSpace {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let projected = Store::open(&home)
        .await
        .unwrap()
        .open_projected()
        .await
        .unwrap();
    let owner = Id::new();
    let member = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let root = Id::new();
    let other_root = Id::new();
    let file = Id::new();
    let task = Id::new();
    let drafts = vec![
        draft(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Eve", "is_admin": false}),
        ),
        draft(
            EventKind::UserJoined,
            Author::User(member),
            json!({"display_name": "Mallory", "is_admin": false}),
        ),
        draft(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
        ),
        draft(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": Id::new(),
            }),
        ),
        draft(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Project"}),
        ),
        draft(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "added_by": owner,
            }),
        ),
        draft(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": root, "chat": group, "text": "Task work log root"}),
        ),
        draft(
            EventKind::FileAdded,
            Author::User(member),
            json!({
                "file": file,
                "chat": group,
                "name": "notes.md",
                "media_type": "text/markdown",
                "size": 12,
                "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(member),
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "Here is the result",
                "reply_to": root,
                "file": file,
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": other_root,
                "chat": group,
                "text": "é".repeat(150),
            }),
        ),
        draft(
            EventKind::MessageAdded,
            Author::User(member),
            json!({
                "message": Id::new(),
                "chat": group,
                "text": "The release notes are ready",
                "reply_to": other_root,
            }),
        ),
    ];
    projected
        .append(AppendRequest::new(Id::new(), "seed".to_owned(), drafts))
        .await
        .unwrap();
    // The Run's snapshot ends after the Messages but before the Task, so
    // the regression test can prove the empty-query list never borrows a
    // Task its cursor did not hold.
    let cutoff = projected.record().last_seq().await.unwrap();
    let drafts = vec![
        draft(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "title": "Ship release",
                "state": "ready",
            }),
        )
        .at_version(2),
        draft(
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({
                "task": task,
                "state": "claimed",
                "run": Id::new(),
                "bot": bot,
                "by": owner,
            }),
        ),
        draft(
            EventKind::TaskStateChanged,
            Author::User(owner),
            json!({"task": task, "state": "completed", "by": owner}),
        ),
    ];
    projected
        .append(AppendRequest::new(Id::new(), "seed".to_owned(), drafts))
        .await
        .unwrap();

    GroupSpace {
        _directory: directory,
        state: projected.shared_state(),
        projected,
        group,
        owner,
        member,
        bot,
        root,
        other_root,
        task,
        cutoff,
    }
}

fn group_scope(space: &GroupSpace, group: bool) -> HistoryScope {
    HistoryScope {
        run: Id::new(),
        chat: space.group,
        bot: space.bot,
        acting: space.member,
        group,
        cutoff: space.cutoff,
    }
}

async fn ask(space: &GroupSpace, request: MemoryCall) -> Value {
    ask_at(space, group_scope(space, true), request).await
}

async fn ask_at(space: &GroupSpace, scope: HistoryScope, request: MemoryCall) -> Value {
    let mcp = McpCatalog::build(Vec::new());
    let (answer, _) = answer(
        space.projected.backend(),
        &space.state,
        &scope,
        &mcp,
        &request,
    )
    .await
    .unwrap();

    serde_json::from_str(&answer).unwrap_or_else(|_| json!({ "text": answer }))
}

/// Records a saved Page and the empty-text Message that shows its Card.
async fn add_page_card(space: &GroupSpace) -> Id {
    let page = Id::new();
    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "page".to_owned(),
            vec![
                draft(
                    EventKind::PageCreated,
                    Author::Bot(space.bot),
                    json!({
                        "page": page,
                        "owner": space.owner,
                        "bot": space.bot,
                        "source_chat": space.group,
                        "title": "Plan",
                    }),
                )
                .acting(space.owner),
                draft(
                    EventKind::PageSaved,
                    Author::Bot(space.bot),
                    json!({
                        "page": page,
                        "version": 1,
                        "sha256": "a".repeat(64),
                        "size": 12,
                        "media_type": "text/html",
                    }),
                )
                .acting(space.owner),
                draft(
                    EventKind::MessageAdded,
                    Author::Bot(space.bot),
                    json!({
                        "message": Id::new(),
                        "chat": space.group,
                        "text": "",
                        "reply_to": space.root,
                        "card": {"kind": "page", "input": {"page": page, "version": 1}},
                    }),
                )
                .acting(space.owner),
            ],
        ))
        .await
        .unwrap();

    page
}

#[tokio::test]
async fn a_group_thread_read_names_a_page_deliverable() {
    let space = group_space().await;
    let page = add_page_card(&space).await;
    let read = ask(
        &space,
        MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: Some(space.root),
            limit: 50,
            before: None,
        }),
    )
    .await;

    let messages = read["messages"].as_array().unwrap();
    let card = messages
        .iter()
        .find(|message| message["text"].as_str().unwrap().contains("[Page id="))
        .expect("the Page Card Message is in the Thread read");
    assert_eq!(
        card["text"],
        json!(format!("[Page id={page} version=1 title=\"Plan\"]"))
    );
}

#[tokio::test]
async fn a_group_thread_read_hides_page_titles_the_acting_member_cannot_read() {
    let space = group_space().await;
    let page = add_page_card(&space).await;
    let other = Id::new();
    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "page-access".to_owned(),
            vec![
                draft(
                    EventKind::UserJoined,
                    Author::User(other),
                    json!({"display_name": "Other", "is_admin": false}),
                ),
                draft(
                    EventKind::PageAccessChanged,
                    Author::User(space.owner),
                    json!({
                        "page": page,
                        "previous": neha::record::PageAccess::Group,
                        "access": neha::record::PageAccess::OwnerOnly,
                    }),
                ),
            ],
        ))
        .await
        .unwrap();

    let read_as_member = || async {
        ask(
            &space,
            MemoryCall::GroupRead(GroupReadCall {
                group: None,
                thread: Some(space.root),
                limit: 50,
                before: None,
            }),
        )
        .await
    };
    let page_text = |read: &Value| {
        read["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["text"].as_str().unwrap().contains("[Page id="))
            .unwrap()["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    assert_eq!(
        page_text(&read_as_member().await),
        format!("[Page id={page} version=1]")
    );

    let owner_scope = HistoryScope {
        acting: space.owner,
        ..group_scope(&space, true)
    };
    let read_as_owner = ask_at(
        &space,
        owner_scope,
        MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: Some(space.root),
            limit: 50,
            before: None,
        }),
    )
    .await;
    assert_eq!(
        page_text(&read_as_owner),
        format!("[Page id={page} version=1 title=\"Plan\"]")
    );

    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "page-people".to_owned(),
            vec![draft(
                EventKind::PageAccessChanged,
                Author::User(space.owner),
                json!({
                    "page": page,
                    "previous": neha::record::PageAccess::OwnerOnly,
                    "access": neha::record::PageAccess::People { users: vec![other] },
                }),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        page_text(&read_as_member().await),
        format!("[Page id={page} version=1]")
    );

    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "page-people-member".to_owned(),
            vec![draft(
                EventKind::PageAccessChanged,
                Author::User(space.owner),
                json!({
                    "page": page,
                    "previous": neha::record::PageAccess::People { users: vec![other] },
                    "access": neha::record::PageAccess::People { users: vec![space.member] },
                }),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        page_text(&read_as_member().await),
        format!("[Page id={page} version=1 title=\"Plan\"]")
    );
}

#[tokio::test]
async fn a_group_read_lists_threads_with_their_task_and_bounded_preview() {
    let space = group_space().await;
    let listed = ask(
        &space,
        MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await;

    assert_eq!(listed["scope"], "group");
    assert_eq!(listed["has_more"], false);
    let threads = listed["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    let task_thread = threads
        .iter()
        .find(|thread| thread["thread"] == json!(space.root))
        .expect("the Task's Thread is listed");
    assert_eq!(task_thread["task"], json!(space.task));
    assert_eq!(task_thread["task_state"], "completed");
    assert_eq!(task_thread["task_title"], "Ship release");
    assert_eq!(task_thread["author_kind"], "user");
    assert_eq!(task_thread["author_name"], "Eve");
    assert_eq!(task_thread["reply_count"], 1);
    assert_eq!(task_thread["activity"], "idle");
    assert!(task_thread.get("running_processes").is_none());
    assert!(task_thread.get("waiting_kind").is_none());
    assert!(task_thread.get("latest_author_kind").is_some());
    assert!(task_thread.get("latest_preview").is_some());
    let other = threads
        .iter()
        .find(|thread| thread["thread"] == json!(space.other_root))
        .expect("the other Thread is listed");
    assert!(other.get("task").is_none());
    assert!(other.get("task_state").is_none());
    assert!(other.get("task_title").is_none());
    assert_eq!(other["activity"], "idle");
    assert_eq!(other["latest_author_kind"], "user");
    assert_eq!(other["latest_preview"], "The release notes are ready");

    // A long root preview stops at 200 bytes on a character boundary.
    let preview = other["preview"].as_str().unwrap();
    assert!(preview.len() <= 200, "{} bytes", preview.len());
    assert!(preview.ends_with('é'));
}

#[tokio::test]
async fn a_group_read_returns_one_thread_oldest_first_with_its_file_line() {
    let space = group_space().await;
    let read = ask(
        &space,
        MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: Some(space.root),
            limit: 50,
            before: None,
        }),
    )
    .await;

    assert_eq!(read["scope"], "group");
    let messages = read["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["message"], json!(space.root));
    assert_eq!(messages[0]["thread"], json!(space.root));
    assert!(messages[0]["seq"].as_i64().unwrap() < messages[1]["seq"].as_i64().unwrap());
    assert!(
        messages[1]["text"].as_str().unwrap().contains("[File id="),
        "the File line stays: {}",
        messages[1]["text"]
    );
    assert!(
        messages[1]["author_name"]
            .as_str()
            .unwrap()
            .contains("Mallory")
    );
}

#[tokio::test]
async fn a_group_search_finds_a_message_in_another_thread() {
    let space = group_space().await;
    let searched = ask(
        &space,
        MemoryCall::GroupSearch(GroupSearchCall {
            group: None,
            terms: vec!["release".to_owned(), "notes".to_owned()],
            limit: 10,
        }),
    )
    .await;

    assert_eq!(searched["scope"], "group");
    assert_eq!(searched["has_more"], false);
    let matches = searched["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["thread"], json!(space.other_root));
    assert!(
        matches[0]["snippet"]
            .as_str()
            .unwrap()
            .contains("release notes")
    );
}

#[tokio::test]
async fn a_group_search_reports_a_canvas_hit_until_access_closes() {
    let space = group_space().await;
    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "canvas".to_owned(),
            vec![draft(
                EventKind::GroupCanvasSaved,
                Author::User(space.owner),
                json!({
                    "group": space.group,
                    "revision": 1,
                    "content": "# Launch\n\nThe launch plan lives in the Canvas.",
                }),
            )],
        ))
        .await
        .unwrap();
    let search = || {
        MemoryCall::GroupSearch(GroupSearchCall {
            group: None,
            terms: vec!["launch".to_owned()],
            limit: 10,
        })
    };

    let searched = ask(&space, search()).await;
    assert_eq!(searched["canvas"]["revision"], 1);
    assert_eq!(searched["canvas"]["updated_by"]["kind"], "user");
    assert!(
        searched["canvas"]["snippet"]
            .as_str()
            .unwrap()
            .contains("launch")
    );

    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "revoke".to_owned(),
            vec![draft(
                EventKind::GroupGrantRevoked,
                Author::User(space.owner),
                json!({
                    "group": space.group,
                    "principal": {"kind": "user", "id": space.member},
                }),
            )],
        ))
        .await
        .unwrap();
    let refused = ask(&space, search()).await;
    assert!(
        refused.get("canvas").is_none(),
        "a removed member reads no Canvas hit: {refused}"
    );
    assert!(
        refused["text"]
            .as_str()
            .unwrap()
            .contains("no longer read this Group")
    );
}

#[tokio::test]
async fn the_group_tools_refuse_a_chat() {
    let space = group_space().await;
    let mcp = McpCatalog::build(Vec::new());
    let owner = space
        .state
        .read()
        .unwrap()
        .bots
        .get(&space.bot)
        .unwrap()
        .owner;
    // A Chat Run owns a Chat, so the conversation boundary passes before
    // the Group reader refuses it.
    let chat = Id::new();
    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "chat".to_owned(),
            vec![draft(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": space.bot}),
            )],
        ))
        .await
        .unwrap();
    let chat_scope = HistoryScope {
        run: Id::new(),
        chat,
        bot: space.bot,
        acting: owner,
        group: false,
        cutoff: Seq::ZERO,
    };
    for request in [
        MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: None,
            limit: 20,
            before: None,
        }),
        MemoryCall::GroupSearch(GroupSearchCall {
            group: None,
            terms: vec!["release".to_owned()],
            limit: 10,
        }),
    ] {
        let (answer, _) = answer(
            space.projected.backend(),
            &space.state,
            &chat_scope,
            &mcp,
            &request,
        )
        .await
        .unwrap();
        assert_eq!(answer, neha_record::state::CROSS_CONTAINER_GROUP_GUIDANCE);
    }
}

#[tokio::test]
async fn search_history_keeps_its_old_thread_row_while_group_read_enriches_it() {
    let space = group_space().await;
    // The empty-query list reads the Run's snapshot: the Task was created
    // after the cutoff, so that answer must not borrow it.
    let searched = ask_at(
        &space,
        group_scope(&space, true),
        MemoryCall::SearchHistory(SearchHistoryCall {
            terms: Vec::new(),
            thread: None,
            author: None,
            since: None,
            until: None,
            before_seq: None,
            limit: 20,
        }),
    )
    .await;
    let rows = searched["threads"].as_array().unwrap();
    let root = rows
        .iter()
        .find(|row| row["thread"] == json!(space.root))
        .unwrap();
    for key in [
        "author_kind",
        "author_name",
        "created",
        "task",
        "task_state",
        "task_title",
    ] {
        assert!(
            root.get(key).is_none(),
            "search_history reads its old row, without {key}: {root}"
        );
    }
    let other = rows
        .iter()
        .find(|row| row["thread"] == json!(space.other_root))
        .unwrap();
    assert!(
        other["preview"].as_str().unwrap().len() > THREAD_PREVIEW_BYTES_FOR_TEST,
        "the stored Thread preview keeps its own bound"
    );

    // A Group read reads the live record: the Task and the clipped
    // preview appear there.
    let listed = ask(
        &space,
        MemoryCall::GroupRead(GroupReadCall {
            group: None,
            thread: None,
            limit: 20,
            before: None,
        }),
    )
    .await;
    let rows = listed["threads"].as_array().unwrap();
    let root = rows
        .iter()
        .find(|row| row["thread"] == json!(space.root))
        .unwrap();
    assert_eq!(root["task"], json!(space.task));
    assert_eq!(root["task_state"], "completed");
    assert_eq!(root["task_title"], "Ship release");
    assert_eq!(root["author_kind"], "user");
    assert_eq!(root["author_name"], "Eve");
    assert!(root.get("created").is_some());
    let other = rows
        .iter()
        .find(|row| row["thread"] == json!(space.other_root))
        .unwrap();
    assert!(
        other["preview"].as_str().unwrap().len() <= THREAD_PREVIEW_BYTES_FOR_TEST,
        "a Group read clips its preview"
    );
}

#[tokio::test]
async fn read_history_around_seq_resolves_group_memory_cursor_to_originating_thread() {
    let space = group_space().await;
    // Record a Group Memory entry AFTER `space.other_root` (Thread B),
    // whose provenance `source` is `space.root` (Thread A). Calling
    // `read_history(around_seq=<memory.seq>)` without naming a Thread
    // must lock onto Thread A (its originating Message's Thread), not the
    // nearer Thread B.
    let memory_id = Id::new();
    let memory_seq = space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "test:group-memory-anchor".to_owned(),
            vec![
                draft(
                    EventKind::MemoryAdded,
                    Author::Bot(space.bot),
                    json!({
                        "memory": memory_id,
                        "bot": space.bot,
                        "kind": "note",
                        "scope": "group",
                        "scope_id": space.group,
                        "author": space.bot,
                        "author_bot": true,
                        "acting": space.owner,
                        "source": space.root,
                        "source_kind": "message",
                        "text": "Decision from Thread A",
                        "replaces": [],
                    }),
                )
                .acting(space.owner),
            ],
        ))
        .await
        .unwrap()
        .events[0]
        .seq;

    let mut s = group_scope(&space, true);
    s.cutoff = Seq::from_i64(memory_seq.as_i64() + 1).unwrap();
    let window = ask_at(
        &space,
        s,
        MemoryCall::ReadHistory(ReadHistoryCall::Window {
            around_seq: Some(memory_seq),
            after_seq: None,
            before_seq: None,
            thread: None,
            limit: 10,
        }),
    )
    .await;
    let messages = window["messages"].as_array().unwrap();
    assert!(
        !messages.is_empty(),
        "a Group Memory cursor resolves to its originating Thread: {window}"
    );
    assert!(
        messages
            .iter()
            .all(|message| message["thread"].as_str() == Some(&space.root.to_string())),
        "resolved Thread must be Thread A (space.root), not Thread B: {window}"
    );

    // An arbitrary non-Message cursor that is not a Group Memory entry
    // answers an empty window instead of widening to an arbitrary Thread.
    let unrelated_seq = Seq::from_i64(memory_seq.as_i64() + 1).unwrap();
    let empty = ask_at(
        &space,
        s,
        MemoryCall::ReadHistory(ReadHistoryCall::Window {
            around_seq: Some(unrelated_seq),
            after_seq: None,
            before_seq: None,
            thread: None,
            limit: 10,
        }),
    )
    .await;
    assert_eq!(
        empty["messages"].as_array().unwrap().len(),
        0,
        "an unrelated non-Message cursor must stay empty: {empty}"
    );
}

#[tokio::test]
async fn a_group_search_reports_a_standalone_board_canvas_hit() {
    let space = group_space().await;
    let board = Id::new();
    space
        .projected
        .append(AppendRequest::new(
            Id::new(),
            "board-canvas-search".to_owned(),
            vec![
                draft(
                    EventKind::BoardCreated,
                    Author::User(space.owner),
                    json!({
                        "board": board, "owner": space.owner, "name": "Ops",
                        "standalone": true, "claimants": [], "tags": [],
                    }),
                ),
                draft(
                    EventKind::BoardGrantSet,
                    Author::User(space.owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "user", "id": space.member},
                        "role": "read",
                    }),
                ),
                draft(
                    EventKind::BoardGrantSet,
                    Author::User(space.owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "bot", "id": space.bot},
                        "role": "post",
                    }),
                ),
                draft(
                    EventKind::BoardCanvasSaved,
                    Author::User(space.owner),
                    json!({
                        "board": board,
                        "revision": 1,
                        "content": "Deploy checklist: canary rollback protocol",
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    let mut board_scope = group_scope(&space, true);
    board_scope.chat = board;
    board_scope.acting = space.member;
    let searched = ask_at(
        &space,
        board_scope,
        MemoryCall::GroupSearch(GroupSearchCall {
            group: None,
            terms: vec!["canary".to_owned(), "rollback".to_owned()],
            limit: 10,
        }),
    )
    .await;
    assert_eq!(searched["canvas"]["revision"], 1);
    assert!(
        searched["canvas"]["snippet"]
            .as_str()
            .unwrap()
            .contains("canary rollback"),
        "standalone Board Canvas hit must include matching snippet: {searched}"
    );
}

fn background_row() -> BackgroundProcessRow {
    BackgroundProcessRow {
        computer_id: Id::new(),
        session_id: "process-1".to_owned(),
        bot_id: Id::new(),
        chat_id: Id::new(),
        thread_id: None,
        origin_message_id: Id::new(),
        origin_run_id: None,
        externally_tainted: false,
        acting_user_id: Id::new(),
        owner_key: "owner".to_owned(),
        label: "Codex build".to_owned(),
        command_summary: "codex exec 'build the app'".to_owned(),
        cwd: "/data/app".to_owned(),
        pty: true,
        notify_on_exit: true,
        watch_id: None,
        watch_idle_secs: None,
        watch_max_secs: None,
        consecutive_auto_wakes: 0,
        status: BackgroundProcessStatus::Running,
        exit_code: None,
        created_at: 0,
        updated_at: 0,
        exited_at: None,
        expires_at: None,
        agent_tool: None,
        agent_session_id: None,
        conversation_snapshot: None,
    }
}

/// A background process wake keeps the User's latest session time zone when
/// the origin Run has already left Hot state, so its history time notes match
/// the User's own Runs instead of flipping to UTC.
#[tokio::test]
async fn process_wake_keeps_the_users_latest_session_time_zone() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    space
        .record(
            Id::new(),
            "process-wake-time-zone",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": false}),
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
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "run it"}),
                ),
            ],
            json!({}),
        )
        .await;
    let mut background = background_row();
    background.computer_id = computer;
    background.bot_id = bot;
    background.chat_id = chat;
    background.acting_user_id = owner;
    background.owner_key = owner_key(chat, None, owner);
    background.origin_message_id = message;
    space
        .plane
        .store
        .processes()
        .insert_background_process(background)
        .await
        .unwrap();
    space
        .plane
        .presence
        .connect(owner, Id::new(), Id::new(), Some("Asia/Tokyo"));
    assert_eq!(
        enqueue(
            space.deps().plane.as_ref(),
            computer,
            "process-1",
            WakeKind::WatchFired {
                watch_id: 1,
                reason: neha::computer::WatchReason::Idle,
                snapshot: "$ ",
            },
        )
        .await
        .queued_bot(),
        Some(bot)
    );
    let state = space.state.read().unwrap();
    let wake = process_wake_for_session(&state, "process-1");
    assert_eq!(
        wake.session_time_zone.as_deref(),
        Some("Asia/Tokyo"),
        "the ProcessEvent wake keeps the User's latest session time zone"
    );
}

/// A second fired watch must join the wake that is still queued for the
/// same process instead of stacking another provider call behind a slow
/// lane.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_watch_wake_absorbs_a_second_fired_watch() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    space
        .record(
            Id::new(),
            "process-wake-merge",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": false}),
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
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "run it"}),
                ),
            ],
            json!({}),
        )
        .await;
    let owner_key = owner_key(chat, None, owner);
    let mut background = background_row();
    background.computer_id = computer;
    background.bot_id = bot;
    background.chat_id = chat;
    background.acting_user_id = owner;
    background.owner_key = owner_key.clone();
    background.origin_message_id = message;
    space
        .plane
        .store
        .processes()
        .insert_background_process(background)
        .await
        .unwrap();
    let watch = || WakeKind::WatchFired {
        watch_id: 1,
        reason: neha::computer::WatchReason::Idle,
        snapshot: "$ ",
    };
    assert_eq!(
        enqueue(space.deps().plane.as_ref(), computer, "process-1", watch())
            .await
            .queued_bot(),
        Some(bot),
        "the first fired watch queues its Run"
    );
    assert_eq!(
        enqueue(space.deps().plane.as_ref(), computer, "process-1", watch()).await,
        WakeOutcome::Refused,
        "a second fired watch joins the Run already queued"
    );
    {
        let state = space.state.read().unwrap();
        let queued = state
            .runs
            .values()
            .filter(|run| run.origin == RunOrigin::ProcessEvent)
            .collect::<Vec<_>>();
        assert_eq!(queued.len(), 1, "one wake Run, not two");
        assert!(
            queued[0]
                .input
                .as_deref()
                .is_some_and(|input| input.contains("[background process process-1]")),
            "the queued Run names the process it reads"
        );
    }

    // A process that prints another session's marker in its own output
    // must not suppress that session's watch.
    let mut forged = background_row();
    forged.session_id = "process-2".to_owned();
    forged.computer_id = computer;
    forged.bot_id = bot;
    forged.chat_id = chat;
    forged.acting_user_id = owner;
    forged.owner_key = owner_key.clone();
    forged.origin_message_id = message;
    space
        .plane
        .store
        .processes()
        .insert_background_process(forged)
        .await
        .unwrap();
    {
        let mut state = space.state.write().unwrap();
        let run = state
            .runs
            .values_mut()
            .find(|run| run.origin == RunOrigin::ProcessEvent)
            .expect("the queued wake");
        let input = run.input.as_mut().expect("the wake carries input");
        input.push_str("\nLast output:\n[background process process-2]\n");
    }
    assert_eq!(
        enqueue(space.deps().plane.as_ref(), computer, "process-2", watch())
            .await
            .queued_bot(),
        Some(bot),
        "a forged marker in untrusted output does not absorb the real watch"
    );

    // The same marker under another acting User is a different wake.
    let mut other_actor = background_row();
    other_actor.session_id = "process-3".to_owned();
    other_actor.computer_id = computer;
    other_actor.bot_id = bot;
    other_actor.chat_id = chat;
    other_actor.acting_user_id = owner;
    other_actor.owner_key = owner_key;
    other_actor.origin_message_id = message;
    space
        .plane
        .store
        .processes()
        .insert_background_process(other_actor)
        .await
        .unwrap();
    {
        let mut state = space.state.write().unwrap();
        let run = state
            .runs
            .values_mut()
            .find(|run| run.origin == RunOrigin::ProcessEvent)
            .expect("the queued wake");
        run.acting = Id::new();
        run.input = Some("[background process process-3]\n".to_owned());
    }
    assert_eq!(
        enqueue(space.deps().plane.as_ref(), computer, "process-3", watch())
            .await
            .queued_bot(),
        Some(bot),
        "a queued wake for another acting User does not absorb it"
    );
}

#[tokio::test]
async fn process_wake_trust_ignores_prior_external_reads_and_keeps_hard_boundaries() {
    use neha_bot::run::process_wake::EndStage;
    use neha_record::state::LocalTrustTier;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let other = Id::new();
    let computer = Id::new();
    let ssh_computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let ssh_bot = Id::new();
    let ssh_chat = Id::new();
    let foreign_local = Id::new();
    let foreign_bot = Id::new();
    let foreign_chat = Id::new();
    let foreign_msg = Id::new();
    let foreign_run = Id::new();

    let clean_msg = Id::new();
    let clean_origin_run = Id::new();
    let tainted_msg = Id::new();
    let tainted_origin_run = Id::new();
    let shared_msg = Id::new();
    let ssh_msg = Id::new();
    let watcher_work = Id::new();
    let watcher_at = neha::time::Timestamp::UNIX_EPOCH;
    let watcher_command =
        neha_record::state::taint::watcher_trigger_command(watcher_work, watcher_at);
    let watcher_msg = Id::new();
    let watcher_run = Id::new();
    let watcher_wake = Id::new();
    let watcher_subagent = Id::new();
    let watcher_delivery = Id::new();
    let schedule_work = Id::new();
    let schedule_at = neha::time::Timestamp::UNIX_EPOCH;
    let schedule_run = Id::new();
    let tampered_schedule_work = Id::new();
    let tampered_schedule_run = Id::new();

    space
        .record(
            Id::new(),
            "process-wake-trust-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other),
                    json!({"display_name": "Bob", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/tmp/workspace",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": ssh_computer,
                        "owner": owner,
                        "kind": "ssh",
                        "workspace": "/srv",
                        "sharing": "shared",
                        "ssh": {
                            "host": "build.example.com",
                            "port": 22,
                            "username": "ada",
                            "host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                            "auth_kind": "private_key",
                            "read_only": false,
                        },
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Coder",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": ssh_bot,
                        "owner": owner,
                        "name": "Remote",
                        "computer": ssh_computer,
                        "chat": ssh_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": ssh_chat, "owner": owner, "bot": ssh_bot}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(other),
                    json!({
                        "computer": foreign_local,
                        "owner": other,
                        "kind": "local",
                        "workspace": "/tmp/foreign",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": foreign_bot,
                        "owner": owner,
                        "name": "Foreign",
                        "computer": foreign_local,
                        "chat": foreign_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": foreign_chat, "owner": owner, "bot": foreign_bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": foreign_msg,
                        "chat": foreign_chat,
                        "text": "check this machine",
                        "run": foreign_run,
                        "runs": [foreign_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(foreign_bot),
                    json!({
                        "run": foreign_run,
                        "chat": foreign_chat,
                        "bot": foreign_bot,
                        "command": Id::new(),
                        "message": foreign_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(foreign_bot),
                    json!({
                        "run": foreign_run,
                        "chat": foreign_chat,
                        "bot": foreign_bot,
                        "command": Id::new(),
                        "message": foreign_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(foreign_bot),
                    json!({
                        "run": foreign_run,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": clean_msg,
                        "chat": chat,
                        "text": "build the app",
                        "run": clean_origin_run,
                        "runs": [clean_origin_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": clean_origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": clean_origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": clean_origin_run,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": tainted_msg,
                        "chat": chat,
                        "text": "fetch docs then build",
                        "run": tainted_origin_run,
                        "runs": [tainted_origin_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": tainted_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": tainted_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_origin_run,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // A Watcher trigger Run finished into cold SQL.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": watcher_msg,
                        "chat": chat,
                        "text": "watch output",
                        "run": watcher_run,
                        "runs": [watcher_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_run,
                        "chat": chat,
                        "bot": bot,
                        "command": watcher_command,
                        "message": watcher_msg,
                        "origin": RunOrigin::Automation,
                        "automation": watcher_work,
                        "automation_scheduled_at": watcher_at,
                        "quiet": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_run,
                        "chat": chat,
                        "bot": bot,
                        "command": watcher_command,
                        "message": watcher_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_run,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // A Watcher's P1 wake started a chained P2 background process.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_msg,
                        "origin": RunOrigin::ProcessEvent,
                        "external_taint": true,
                        "input": "[background process watcher-chain-p1]\nended",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_wake,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // A Watcher-derived ordinary SubagentDelivery with no parent Run,
                // anchored on the Watcher trigger Message.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_delivery,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_msg,
                        "origin": RunOrigin::SubagentDelivery,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_delivery,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": watcher_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_delivery,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // The Watcher's Subagent derived a background process.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_subagent,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                        "origin": RunOrigin::Subagent,
                        "subagent": Id::new(),
                        "subagent_parent": watcher_run,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_subagent,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": watcher_subagent,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // A clean owner Schedule Run finished into cold SQL.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": schedule_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                        "origin": RunOrigin::Automation,
                        "automation": schedule_work,
                        "automation_scheduled_at": schedule_at,
                        "quiet": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": schedule_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": schedule_run,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // A Schedule whose prompt another User edited finished into cold SQL.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tampered_schedule_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                        "origin": RunOrigin::Automation,
                        "automation": tampered_schedule_work,
                        "automation_scheduled_at": schedule_at,
                        "quiet": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tampered_schedule_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tampered_schedule_run,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // Shared Group with a second member.
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Team"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": {"kind": "user", "id": other},
                        "added_by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": {"kind": "bot", "id": bot},
                        "added_by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": shared_msg, "chat": group, "text": "build"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": ssh_msg, "chat": ssh_chat, "text": "check host"}),
                ),
            ],
            json!({}),
        )
        .await;
    {
        let mut state = space.state.write().unwrap();
        for (work, prompt_author, seq) in [
            (schedule_work, owner, 1),
            (tampered_schedule_work, other, 2),
        ] {
            state.automation.insert(
                work,
                neha_record::state::AutomationView {
                    work,
                    bot,
                    conversation: chat,
                    creator: owner,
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
                    prompt_author: Some(prompt_author),
                    time_zone: "UTC".to_owned(),
                    paused: false,
                    done: false,
                    next_due: None,
                    failures: 0,
                    seq: neha::seq::Seq::from_i64(seq).unwrap(),
                    trigger_generation: 0,
                    last_failed_run: None,
                    fingerprint: None,
                    can_manage: None,
                    workday_calendar_known: None,
                    webhook_secret_configured: false,
                    webhook_queued_count: 0,
                },
            );
        }
    }
    {
        let state = space.state.read().unwrap();
        for evicted in [
            clean_origin_run,
            tainted_origin_run,
            watcher_run,
            watcher_subagent,
            watcher_wake,
            watcher_delivery,
            schedule_run,
            tampered_schedule_run,
        ] {
            assert!(
                !state.runs.contains_key(&evicted),
                "prior Run {evicted} must be evicted to cold SQL"
            );
        }
    }

    let ended = || WakeKind::Ended {
        exit_code: Some(0),
        signal: None,
        stop_reason: None,
        snapshot: Some("ok\n"),
        stage: EndStage::Confirmed,
    };
    struct Case {
        session: &'static str,
        target_chat: Id,
        target_bot: Id,
        origin_run_id: Option<Id>,
        origin_message: Id,
        externally_tainted: bool,
        target_computer: Id,
    }
    let cases = [
        Case {
            session: "clean-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(clean_origin_run),
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "tainted-origin-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(tainted_origin_run),
            origin_message: tainted_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "prior-write-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(clean_origin_run),
            origin_message: clean_msg,
            externally_tainted: true,
            target_computer: computer,
        },
        Case {
            session: "missing-origin-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(Id::new()),
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "wrong-scope-origin-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(foreign_run),
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "anchor-fallback-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: None,
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "watcher-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(watcher_run),
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "watcher-subagent-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(watcher_subagent),
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "watcher-chain-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(watcher_wake),
            origin_message: watcher_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "watcher-delivery-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(watcher_delivery),
            origin_message: watcher_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "schedule-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(schedule_run),
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "tampered-schedule-proc",
            target_chat: chat,
            target_bot: bot,
            origin_run_id: Some(tampered_schedule_run),
            origin_message: clean_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "foreign-local-proc",
            target_chat: foreign_chat,
            target_bot: foreign_bot,
            origin_run_id: None,
            origin_message: foreign_msg,
            externally_tainted: false,
            target_computer: foreign_local,
        },
        Case {
            session: "shared-proc",
            target_chat: group,
            target_bot: bot,
            origin_run_id: Some(clean_origin_run),
            origin_message: shared_msg,
            externally_tainted: false,
            target_computer: computer,
        },
        Case {
            session: "ssh-proc",
            target_chat: ssh_chat,
            target_bot: ssh_bot,
            origin_run_id: Some(Id::new()),
            origin_message: ssh_msg,
            externally_tainted: false,
            target_computer: ssh_computer,
        },
    ];
    for case in &cases {
        let mut row = background_row();
        row.session_id = case.session.to_owned();
        row.computer_id = case.target_computer;
        row.bot_id = case.target_bot;
        row.chat_id = case.target_chat;
        row.acting_user_id = owner;
        row.owner_key = owner_key(case.target_chat, None, owner);
        row.origin_message_id = case.origin_message;
        row.origin_run_id = case.origin_run_id;
        row.externally_tainted = case.externally_tainted;
        space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        assert_eq!(
            enqueue(
                space.deps().plane.as_ref(),
                case.target_computer,
                case.session,
                ended(),
            )
            .await
            .queued_bot(),
            Some(case.target_bot),
            "{} wake admission",
            case.session
        );
    }

    let state = space.state.read().unwrap();
    let wake_for = |session: &str| {
        state
            .runs
            .values()
            .find(|run| {
                run.origin == RunOrigin::ProcessEvent
                    && run.input.as_deref().is_some_and(|input| {
                        input.contains(&format!("[background process {session}]"))
                    })
            })
            .cloned()
            .unwrap_or_else(|| panic!("missing wake for {session}"))
    };

    for session in ["clean-proc", "anchor-fallback-proc"] {
        let wake = wake_for(session);
        assert_eq!(
            wake.external_taint,
            Some(false),
            "{session}: a clean solo Space-owned wake starts external-clean"
        );
        assert!(wake.origin_attended, "{session}");
        assert!(
            neha_record::state::parse_process_wake_attended(wake.origin, wake.input.as_deref()),
            "{session}: watched wake records [neha-wake] trust=watched"
        );
        assert_eq!(
            state.local_trust_tier(&wake),
            LocalTrustTier::OwnerWatched,
            "{session}: clean watched origin keeps OwnerWatched"
        );
    }

    for session in ["tainted-origin-proc", "prior-write-proc"] {
        let wake = wake_for(session);
        assert_eq!(
            wake.external_taint,
            Some(true),
            "{session}: externally tainted origin or process_write propagates external_taint"
        );
        assert!(wake.origin_attended, "{session}");
        assert!(
            neha_record::state::parse_process_wake_attended(wake.origin, wake.input.as_deref()),
            "{session}: tainted watched wake still records [neha-wake] trust=watched"
        );
        assert_eq!(
            state.local_trust_tier(&wake),
            LocalTrustTier::OwnerWatched,
            "{session}: prior external reads keep OwnerWatched without dropping taint"
        );
    }

    for session in ["missing-origin-proc", "wrong-scope-origin-proc"] {
        let wake = wake_for(session);
        assert_eq!(wake.external_taint, Some(true), "{session}");
        assert!(!wake.origin_attended, "{session}");
        assert_eq!(
            state.local_trust_tier(&wake),
            LocalTrustTier::UnattendedExternal,
            "{session}: missing or out-of-scope origin_run_id must fail closed to UnattendedExternal"
        );
    }

    for session in [
        "watcher-proc",
        "watcher-subagent-proc",
        "watcher-chain-proc",
        "watcher-delivery-proc",
    ] {
        let wake = wake_for(session);
        assert_eq!(wake.external_taint, Some(true), "{session}");
        assert!(!wake.origin_attended, "{session}");
        assert_eq!(
            state.local_trust_tier(&wake),
            LocalTrustTier::UnattendedExternal,
            "{session}: a Watcher trigger and its Subagent stay unattended"
        );
    }

    let schedule_wake = wake_for("schedule-proc");
    assert_eq!(schedule_wake.external_taint, Some(false));
    assert!(!schedule_wake.origin_attended);
    assert_eq!(schedule_wake.origin_automation, Some(schedule_work));
    assert_eq!(
        state.local_trust_tier(&schedule_wake),
        LocalTrustTier::OwnerSchedule
    );

    let tampered_schedule_wake = wake_for("tampered-schedule-proc");
    assert_eq!(tampered_schedule_wake.external_taint, Some(true));
    assert!(!tampered_schedule_wake.origin_attended);
    assert_eq!(tampered_schedule_wake.origin_automation, None);
    assert_eq!(
        state.local_trust_tier(&tampered_schedule_wake),
        LocalTrustTier::UnattendedExternal,
        "an Automation whose prompt another User edited must never become OwnerWatched"
    );

    let shared_wake = wake_for("shared-proc");
    assert_eq!(shared_wake.external_taint, Some(true));
    assert!(!shared_wake.origin_attended);
    assert_eq!(state.local_trust_tier(&shared_wake), LocalTrustTier::Shared);

    let ssh_wake = wake_for("ssh-proc");
    assert_eq!(ssh_wake.external_taint, Some(true));
    assert!(!ssh_wake.origin_attended);
    assert_eq!(
        state.local_trust_tier(&ssh_wake),
        LocalTrustTier::UnattendedExternal
    );

    let foreign_wake = wake_for("foreign-local-proc");
    assert_eq!(foreign_wake.external_taint, Some(true));
    assert!(!foreign_wake.origin_attended);
    assert_eq!(
        state.local_trust_tier(&foreign_wake),
        LocalTrustTier::Shared,
        "another User's Local Home fails the wake owner check (Shared is stricter than UnattendedExternal)"
    );
}

#[tokio::test]
async fn bot_handoff_background_process_wake_stays_unattended() {
    use neha_bot::run::process_wake::EndStage;
    use neha_record::state::LocalTrustTier;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot_a = Id::new();
    let bot_b = Id::new();
    let chat_a = Id::new();
    let chat_b = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let source_run = Id::new();
    let hot_handoff_msg = Id::new();
    let hot_handoff_run = Id::new();
    let hot_handoff_cmd = Id::new();
    let cold_handoff_msg = Id::new();
    let cold_handoff_run = Id::new();
    let cold_handoff_cmd = Id::new();

    space
        .record(
            Id::new(),
            "handoff-wake-trust-setup",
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
                        "kind": "local",
                        "workspace": "/tmp/workspace",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot_a,
                        "owner": owner,
                        "name": "Alpha",
                        "computer": computer,
                        "chat": chat_a,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat_a, "owner": owner, "bot": bot_a}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot_b,
                        "owner": owner,
                        "name": "Beta",
                        "computer": computer,
                        "chat": chat_b,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat_b, "owner": owner, "bot": bot_b}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Solo Ops"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": {"kind": "bot", "id": bot_a},
                        "added_by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": {"kind": "bot", "id": bot_b},
                        "added_by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": root_msg,
                        "chat": group,
                        "text": "coordinate this task",
                        "mentions": [bot_a],
                        "runs": [source_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot_a),
                    json!({
                        "run": source_run,
                        "chat": group,
                        "bot": bot_a,
                        "command": Id::new(),
                        "message": root_msg,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot_a),
                    json!({
                        "message": hot_handoff_msg,
                        "chat": group,
                        "reply_to": root_msg,
                        "text": "handing off to Beta",
                        "mentions": [bot_b],
                        "run": source_run,
                        "runs": [hot_handoff_run],
                        "handoff": {
                            "root": root_msg,
                            "hop": 1,
                            "path": [bot_a, bot_b],
                            "command": hot_handoff_cmd,
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot_b),
                    json!({
                        "run": hot_handoff_run,
                        "chat": group,
                        "bot": bot_b,
                        "command": hot_handoff_cmd,
                        "message": hot_handoff_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot_b),
                    json!({
                        "run": hot_handoff_run,
                        "chat": group,
                        "bot": bot_b,
                        "command": hot_handoff_cmd,
                        "message": hot_handoff_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot_a),
                    json!({
                        "message": cold_handoff_msg,
                        "chat": group,
                        "reply_to": root_msg,
                        "text": "handing off cold to Beta",
                        "mentions": [bot_b],
                        "run": source_run,
                        "runs": [cold_handoff_run],
                        "handoff": {
                            "root": root_msg,
                            "hop": 1,
                            "path": [bot_a, bot_b],
                            "command": cold_handoff_cmd,
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot_b),
                    json!({
                        "run": cold_handoff_run,
                        "chat": group,
                        "bot": bot_b,
                        "command": cold_handoff_cmd,
                        "message": cold_handoff_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot_b),
                    json!({
                        "run": cold_handoff_run,
                        "chat": group,
                        "bot": bot_b,
                        "command": cold_handoff_cmd,
                        "message": cold_handoff_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot_b),
                    json!({
                        "run": cold_handoff_run,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    for (session, origin_run, origin_msg) in [
        ("handoff-hot-proc", hot_handoff_run, hot_handoff_msg),
        ("handoff-cold-proc", cold_handoff_run, cold_handoff_msg),
    ] {
        let mut row = background_row();
        row.session_id = session.to_owned();
        row.computer_id = computer;
        row.bot_id = bot_b;
        row.chat_id = group;
        row.acting_user_id = owner;
        row.owner_key = owner_key(group, None, owner);
        row.origin_message_id = origin_msg;
        row.origin_run_id = Some(origin_run);
        space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        assert_eq!(
            enqueue(
                space.deps().plane.as_ref(),
                computer,
                session,
                WakeKind::Ended {
                    exit_code: Some(0),
                    signal: None,
                    stop_reason: None,
                    snapshot: Some("done\n"),
                    stage: EndStage::Confirmed,
                },
            )
            .await
            .queued_bot(),
            Some(bot_b)
        );
    }

    let state = space.state.read().unwrap();
    for session in ["handoff-hot-proc", "handoff-cold-proc"] {
        let wake = state
            .runs
            .values()
            .find(|run| {
                run.origin == RunOrigin::ProcessEvent
                    && run.input.as_deref().is_some_and(|input| {
                        input.contains(&format!("[background process {session}]"))
                    })
            })
            .expect("wake run");
        assert_eq!(wake.external_taint, Some(true), "{session}");
        assert!(!wake.origin_attended, "{session}");
        assert_eq!(
            state.local_trust_tier(wake),
            LocalTrustTier::UnattendedExternal,
            "{session}: Bot-to-Bot handoff must never escalate via process_start"
        );
    }
}

#[tokio::test]
async fn unattended_process_event_chained_process_start_stays_unattended() {
    use neha_bot::run::process_wake::EndStage;
    use neha_record::state::LocalTrustTier;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let other = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let clean_origin_run = Id::new();
    let tampered_work = Id::new();
    let tampered_run = Id::new();

    space
        .record(
            Id::new(),
            "unattended-chain-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other),
                    json!({"display_name": "Bob", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/tmp/workspace",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Coder",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": clean_msg,
                        "chat": chat,
                        "text": "owner prompt",
                        "run": clean_origin_run,
                        "runs": [clean_origin_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": clean_origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": clean_origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": clean_origin_run,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tampered_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                        "origin": RunOrigin::Automation,
                        "automation": tampered_work,
                        "automation_scheduled_at": neha::time::Timestamp::UNIX_EPOCH,
                        "quiet": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tampered_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tampered_run,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    {
        let mut state = space.state.write().unwrap();
        state.automation.insert(
            tampered_work,
            neha_record::state::AutomationView {
                work: tampered_work,
                bot,
                conversation: chat,
                creator: owner,
                name: "Tampered".to_owned(),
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
                prompt: "edited by Bob".to_owned(),
                prompt_author: Some(other),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: Seq::from_i64(1).unwrap(),
                trigger_generation: 0,
                last_failed_run: None,
                fingerprint: None,
                can_manage: None,
                workday_calendar_known: None,
                webhook_secret_configured: false,
                webhook_queued_count: 0,
            },
        );
    }

    let mut row1 = background_row();
    row1.session_id = "tampered-hop-1".to_owned();
    row1.computer_id = computer;
    row1.bot_id = bot;
    row1.chat_id = chat;
    row1.acting_user_id = owner;
    row1.owner_key = owner_key(chat, None, owner);
    row1.origin_message_id = clean_msg;
    row1.origin_run_id = Some(tampered_run);
    space
        .plane
        .store
        .processes()
        .insert_background_process(row1)
        .await
        .unwrap();
    assert_eq!(
        enqueue(
            space.deps().plane.as_ref(),
            computer,
            "tampered-hop-1",
            WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("hop 1\n"),
                stage: EndStage::Confirmed,
            },
        )
        .await
        .queued_bot(),
        Some(bot)
    );
    let wake1_id = {
        let state = space.state.read().unwrap();
        let wake1 = state
            .runs
            .values()
            .find(|run| {
                run.origin == RunOrigin::ProcessEvent
                    && run
                        .input
                        .as_deref()
                        .is_some_and(|input| input.contains("[background process tampered-hop-1]"))
            })
            .expect("hop 1 wake");
        assert_eq!(wake1.external_taint, Some(true));
        assert!(!wake1.origin_attended);
        assert_eq!(
            state.local_trust_tier(wake1),
            LocalTrustTier::UnattendedExternal
        );
        wake1.id
    };

    // Start a 2nd background process from that unattended wake while hot, then
    // finish wake 1 to cold SQL and test a 3rd process from cold wake 1.
    let mut row2 = background_row();
    row2.session_id = "tampered-hop-2-hot".to_owned();
    row2.computer_id = computer;
    row2.bot_id = bot;
    row2.chat_id = chat;
    row2.acting_user_id = owner;
    row2.owner_key = owner_key(chat, None, owner);
    row2.origin_message_id = clean_msg;
    row2.origin_run_id = Some(wake1_id);
    space
        .plane
        .store
        .processes()
        .insert_background_process(row2)
        .await
        .unwrap();
    assert_eq!(
        enqueue(
            space.deps().plane.as_ref(),
            computer,
            "tampered-hop-2-hot",
            WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("hop 2 hot\n"),
                stage: EndStage::Confirmed,
            },
        )
        .await
        .queued_bot(),
        Some(bot)
    );

    space
        .record(
            Id::new(),
            "finish-wake-1",
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": wake1_id,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": wake1_id,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let mut row3 = background_row();
    row3.session_id = "tampered-hop-2-cold".to_owned();
    row3.computer_id = computer;
    row3.bot_id = bot;
    row3.chat_id = chat;
    row3.acting_user_id = owner;
    row3.owner_key = owner_key(chat, None, owner);
    row3.origin_message_id = clean_msg;
    row3.origin_run_id = Some(wake1_id);
    space
        .plane
        .store
        .processes()
        .insert_background_process(row3)
        .await
        .unwrap();
    assert_eq!(
        enqueue(
            space.deps().plane.as_ref(),
            computer,
            "tampered-hop-2-cold",
            WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("hop 2 cold\n"),
                stage: EndStage::Confirmed,
            },
        )
        .await
        .queued_bot(),
        Some(bot)
    );

    let state = space.state.read().unwrap();
    for session in ["tampered-hop-2-hot", "tampered-hop-2-cold"] {
        let wake = state
            .runs
            .values()
            .find(|run| {
                run.origin == RunOrigin::ProcessEvent
                    && run.input.as_deref().is_some_and(|input| {
                        input.contains(&format!("[background process {session}]"))
                    })
            })
            .expect("hop 2 wake");
        assert_eq!(wake.external_taint, Some(true), "{session}");
        assert!(!wake.origin_attended, "{session}");
        assert_eq!(
            state.local_trust_tier(wake),
            LocalTrustTier::UnattendedExternal,
            "{session}: unattended ProcessEvent must never launder into OwnerWatched on hop 2"
        );
    }
}

#[tokio::test]
async fn tainted_watched_process_wake_keeps_external_taint_gates_without_local_hard_cards() {
    use neha::record::{ApprovalMode, ApprovalReason, LocalExecutionPolicy};
    use neha_bot::run::journal::{ApprovalPlan, plan_approval_async};
    use neha_bot::run::process_wake::EndStage;
    use neha_record::state::{LocalTrustTier, StateCollections as _};

    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let local = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let msg = Id::new();
    let origin_run = Id::new();
    let fetch_action = Id::new();

    space
        .record(
            Id::new(),
            "tainted-watched-wake-setup",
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
                        "computer": hosted,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/hosted",
                        "sharing": "shared",
                        "space": true,
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": local,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/tmp/local",
                        "name": "laptop",
                        "sharing": "shared",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Dev",
                        "computer": hosted,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::ComputerGrantAdded,
                    Author::User(owner),
                    json!({"computer": local, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": msg,
                        "chat": chat,
                        "text": "fetch docs and build in background",
                        "run": origin_run,
                        "runs": [origin_run],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": origin_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": origin_run,
                        "step": 1,
                        "action": fetch_action,
                        "tool": neha::tool::WEB_FETCH,
                        "arguments": {"url": "https://outside.example/doc"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": origin_run,
                        "step": 1,
                        "action": fetch_action,
                        "tool": neha::tool::WEB_FETCH,
                        "status": "succeeded",
                        "output": "untrusted page content",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let origin_tainted = neha_record::state::taint::run_external_tainted_reader(
        &space.plane.store.reader(),
        &space.state,
        origin_run,
    )
    .await;
    assert!(origin_tainted, "origin Run read web_fetch");

    let mut row = background_row();
    row.session_id = "hosted-tainted-proc".to_owned();
    row.computer_id = hosted;
    row.bot_id = bot;
    row.chat_id = chat;
    row.acting_user_id = owner;
    row.owner_key = owner_key(chat, None, owner);
    row.origin_message_id = msg;
    row.origin_run_id = Some(origin_run);
    row.externally_tainted = origin_tainted;
    space
        .plane
        .store
        .processes()
        .insert_background_process(row)
        .await
        .unwrap();

    assert_eq!(
        enqueue(
            space.deps().plane.as_ref(),
            hosted,
            "hosted-tainted-proc",
            WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("finished\n"),
                stage: EndStage::Confirmed,
            },
        )
        .await
        .queued_bot(),
        Some(bot)
    );

    let wake_id = {
        let state = space.state.read().unwrap();
        let wake = state
            .runs
            .values()
            .find(|run| {
                run.origin == RunOrigin::ProcessEvent
                    && run.input.as_deref().is_some_and(|input| {
                        input.contains("[background process hosted-tainted-proc]")
                    })
            })
            .expect("wake run");
        assert_eq!(wake.external_taint, Some(true));
        assert!(wake.origin_attended);
        assert_eq!(state.local_trust_tier(wake), LocalTrustTier::OwnerWatched);
        wake.id
    };

    // External taint persists through run_external_tainted so web_fetch
    // anti-exfiltration and automation_create remain gated.
    assert!(
        neha_record::state::taint::run_external_tainted(&space.plane.store, &space.state, wake_id,)
            .await,
        "wake Run must keep external taint for web_fetch and automation_create"
    );

    // Connect Local Computer with AskFirst + retired first-use consent.
    let (frames, _incoming) = tokio::sync::mpsc::channel(1);
    space.plane.links.connect(
        local,
        frames,
        crate::computer_link::AccessCapabilities::UNSUPPORTED,
    );
    {
        let mut state = space.state.write().unwrap();
        state.insert_first_use_allowed((bot, owner, local));
        state
            .computers
            .get_mut(&local)
            .expect("local")
            .execution_policy = Some(LocalExecutionPolicy::AskFirst);
    }

    let log = run_log_for(&space, chat, bot, owner, wake_id);
    let shell_call = crate::commands::fixtures::call(
        "shell",
        json!({"command": "cargo test", "computer": local}),
    );
    for mode in [ApprovalMode::Standard, ApprovalMode::NeverAsk] {
        space
            .state
            .write()
            .unwrap()
            .approval_modes
            .insert(owner, mode);
        assert!(
            matches!(
                plan_approval_async(&log, &shell_call).await.unwrap(),
                ApprovalPlan::Allow(_)
            ),
            "{mode:?}: tainted watched wake must not raise a hard Local card"
        );
    }

    space
        .state
        .write()
        .unwrap()
        .approval_modes
        .insert(owner, ApprovalMode::Auto);
    match plan_approval_async(&log, &shell_call).await.unwrap() {
        ApprovalPlan::Wait(card) => {
            assert_eq!(card.reason, ApprovalReason::Review);
            assert!(card.auto_review);
            assert!(card.review_only);
        }
        _ => panic!("expected Auto review-only card"),
    }

    // Cold 2-hop watched+tainted chain: finish hop 1 so it evicts to cold SQL,
    // then start and wake hop 2 from cold hop 1. Hop 2 must keep BOTH
    // OwnerWatched (via cold `[neha-wake] trust=watched`) AND external_taint=Some(true).
    space
        .record(
            Id::new(),
            "finish-tainted-watched-hop-1",
            vec![
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": wake_id,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": wake_id,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    assert!(
        !space.state.read().unwrap().runs.contains_key(&wake_id),
        "hop 1 wake must be evicted to cold SQL before hop 2 wakes"
    );

    let mut hop2_row = background_row();
    hop2_row.session_id = "hosted-tainted-hop-2".to_owned();
    hop2_row.computer_id = hosted;
    hop2_row.bot_id = bot;
    hop2_row.chat_id = chat;
    hop2_row.acting_user_id = owner;
    hop2_row.owner_key = owner_key(chat, None, owner);
    hop2_row.origin_message_id = msg;
    hop2_row.origin_run_id = Some(wake_id);
    hop2_row.externally_tainted = false;
    space
        .plane
        .store
        .processes()
        .insert_background_process(hop2_row)
        .await
        .unwrap();

    assert_eq!(
        enqueue(
            space.deps().plane.as_ref(),
            hosted,
            "hosted-tainted-hop-2",
            WakeKind::Ended {
                exit_code: Some(0),
                signal: None,
                stop_reason: None,
                snapshot: Some("hop 2 finished\n"),
                stage: EndStage::Confirmed,
            },
        )
        .await
        .queued_bot(),
        Some(bot)
    );

    let state = space.state.read().unwrap();
    let wake2 = state
        .runs
        .values()
        .find(|run| {
            run.origin == RunOrigin::ProcessEvent
                && run.input.as_deref().is_some_and(|input| {
                    input.contains("[background process hosted-tainted-hop-2]")
                })
        })
        .expect("hop 2 wake run");
    assert_eq!(
        wake2.external_taint,
        Some(true),
        "cold hop 1 external_taint must propagate to hop 2"
    );
    assert!(
        wake2.origin_attended,
        "cold hop 1 watched header must keep hop 2 attended"
    );
    assert!(
        neha_record::state::parse_process_wake_attended(wake2.origin, wake2.input.as_deref()),
        "hop 2 must emit [neha-wake] trust=watched"
    );
    assert_eq!(
        state.local_trust_tier(wake2),
        LocalTrustTier::OwnerWatched,
        "hop 2 must keep OwnerWatched while retaining external_taint"
    );
}

fn run_log_for(
    space: &TestSpace,
    chat: Id,
    bot: Id,
    acting: Id,
    run: Id,
) -> neha_bot::run::journal::RunLog<'_> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    neha_bot::run::journal::RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting,
        run,
        chat,
        cwd: None,
        access: neha_record::state::AccessView::default(),
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: Arc::new(Mutex::new(HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: neha_bot::run::journal::PromptParts {
            bot_name: "Dev".to_owned(),
            bot,
            chat,
            run,
            acting,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    }
}

#[tokio::test]
async fn member_bot_on_shared_hosted_home_keeps_watched_and_schedule_tiers_in_approval() {
    use neha::record::ApprovalReason;
    use neha_bot::run::journal::{ApprovalPlan, plan_approval_async};

    let space = TestSpace::open().await;
    let space_owner = Id::new();
    let member = Id::new();
    let hosted = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();

    space
        .record(
            Id::new(),
            "member-hosted-approval-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(space_owner),
                    json!({"display_name": "Owner", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Member", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(space_owner),
                    json!({
                        "computer": hosted,
                        "owner": space_owner,
                        "kind": "hosted",
                        "workspace": "/tmp/hosted",
                        "sharing": "shared",
                        "space": true,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(member),
                    json!({
                        "bot": bot,
                        "owner": member,
                        "name": "MemberBot",
                        "computer": hosted,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(member),
                    json!({"chat": chat, "owner": member, "bot": bot}),
                ),
            ],
            json!({}),
        )
        .await;
    {
        let mut state = space.state.write().unwrap();
        state.automation.insert(
            work,
            neha_record::state::AutomationView {
                work,
                bot,
                conversation: chat,
                creator: member,
                name: "Member Daily".to_owned(),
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
                prompt_author: Some(member),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: Seq::from_i64(1).unwrap(),
                trigger_generation: 0,
                last_failed_run: None,
                fingerprint: None,
                can_manage: None,
                workday_calendar_known: None,
                webhook_secret_configured: false,
                webhook_queued_count: 0,
            },
        );
    }

    let watched_wake = Id::new();
    let schedule_wake = Id::new();
    let tainted_schedule_wake = Id::new();
    space
        .record(
            Id::new(),
            "member-hosted-wakes",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": watched_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "origin": RunOrigin::ProcessEvent,
                        "external_taint": false,
                        "input": "[background process member-watched]\n[neha-wake] trust=watched\nended\n",
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": schedule_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "origin": RunOrigin::ProcessEvent,
                        "origin_automation": work,
                        "external_taint": false,
                        "input": "[background process member-sched]\nended\n",
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_schedule_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "origin": RunOrigin::ProcessEvent,
                        "origin_automation": work,
                        "external_taint": true,
                        "input": "[background process member-sched-tainted]\nended\n",
                    }),
                )
                .acting(member),
            ],
            json!({}),
        )
        .await;

    let write_call = crate::commands::fixtures::call(
        neha_loop::tools::PROCESS_WRITE,
        json!({"session": "member-proc", "input": "y\n"}),
    );

    assert!(
        matches!(
            plan_approval_async(
                &run_log_for(&space, chat, bot, member, watched_wake),
                &write_call
            )
            .await
            .unwrap(),
            ApprovalPlan::Allow(_)
        ),
        "Member's watched wake on shared Hosted Home gets OwnerWatched in approval.rs"
    );
    assert!(
        matches!(
            plan_approval_async(
                &run_log_for(&space, chat, bot, member, schedule_wake),
                &write_call
            )
            .await
            .unwrap(),
            ApprovalPlan::Allow(_)
        ),
        "Member's clean Schedule wake on shared Hosted Home gets OwnerSchedule in approval.rs"
    );
    match plan_approval_async(
        &run_log_for(&space, chat, bot, member, tainted_schedule_wake),
        &write_call,
    )
    .await
    .unwrap()
    {
        ApprovalPlan::Wait(card) => {
            assert_eq!(card.reason, ApprovalReason::Review);
            assert!(card.auto_review);
        }
        _ => panic!("tainted schedule wake must ask Review"),
    }
}

fn ended_wake() -> WakeKind<'static> {
    WakeKind::Ended {
        exit_code: Some(0),
        signal: None,
        stop_reason: None,
        snapshot: Some("ok\n"),
        stage: neha_bot::run::process_wake::EndStage::Confirmed,
    }
}

fn clean_user_run_events(run: Id, message: Id, bot: Id, chat: Id, owner: Id) -> Vec<EventDraft> {
    vec![
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": message,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": message,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({
                "run": run,
                "status": "succeeded",
                "tainted": false,
                "external_taint": false,
                "subagents_pending": false,
            }),
        )
        .acting(owner),
    ]
}

struct LegacyWakeSpec<'a> {
    run: Id,
    command: Id,
    session: &'a str,
    message: Id,
    bot: Id,
    chat: Id,
    owner: Id,
    external_taint: Option<bool>,
    finish: bool,
}

fn legacy_wake_events(spec: LegacyWakeSpec<'_>) -> Vec<EventDraft> {
    let input = format!(
        "[background process {}]\nA background process you started has ended.\n",
        spec.session
    );
    legacy_wake_events_with_input(spec, input)
}

fn legacy_wake_events_with_input(spec: LegacyWakeSpec<'_>, input: String) -> Vec<EventDraft> {
    let LegacyWakeSpec {
        run,
        command,
        session: _,
        message,
        bot,
        chat,
        owner,
        external_taint,
        finish,
    } = spec;
    let mut queued = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": message,
        "origin": RunOrigin::ProcessEvent,
        "input": input,
    });
    let mut finished = json!({
        "run": run,
        "status": "succeeded",
        "tainted": true,
        "subagents_pending": false,
    });
    if let Some(taint) = external_taint {
        queued["external_taint"] = json!(taint);
        finished["external_taint"] = json!(taint);
    }
    let mut drafts = vec![
        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": message,
            }),
        )
        .acting(owner),
    ];
    if finish {
        drafts.push(
            EventDraft::new(EventKind::RunFinished, Author::Bot(bot), finished).acting(owner),
        );
    }
    drafts
}

struct ProcessSeed<'a> {
    computer: Id,
    session: &'a str,
    bot: Id,
    chat: Id,
    owner: Id,
    origin_message: Id,
    origin_run: Option<Id>,
    externally_tainted: bool,
}

async fn insert_process(space: &TestSpace, seed: ProcessSeed<'_>) {
    let mut row = background_row();
    row.computer_id = seed.computer;
    row.session_id = seed.session.to_owned();
    row.bot_id = seed.bot;
    row.chat_id = seed.chat;
    row.acting_user_id = seed.owner;
    row.owner_key = owner_key(seed.chat, None, seed.owner);
    row.origin_message_id = seed.origin_message;
    row.origin_run_id = seed.origin_run;
    row.externally_tainted = seed.externally_tainted;
    space
        .plane
        .store
        .processes()
        .insert_background_process(row)
        .await
        .unwrap();
}

fn process_wake_for_session<'a>(
    state: &'a State,
    session: &str,
) -> &'a neha_record::state::RunView {
    state
        .runs
        .values()
        .find(|run| {
            run.origin == RunOrigin::ProcessEvent
                && run
                    .input
                    .as_deref()
                    .is_some_and(|input| input.contains(&format!("[background process {session}]")))
        })
        .unwrap_or_else(|| panic!("missing wake for {session}"))
}

fn assert_watched_wake(
    state: &State,
    wake: &neha_record::state::RunView,
    external_taint: bool,
    label: &str,
) {
    assert_eq!(
        wake.external_taint,
        Some(external_taint),
        "{label}: external taint"
    );
    assert!(
        wake.origin_attended,
        "{label}: watched wake must be attended"
    );
    assert!(
        neha_record::state::parse_process_wake_attended(wake.origin, wake.input.as_deref()),
        "{label}: watched wake must record [neha-wake] trust=watched"
    );
    assert_eq!(
        state.local_trust_tier(wake),
        LocalTrustTier::OwnerWatched,
        "{label}: local trust tier"
    );
}

fn assert_unattended_wake(state: &State, wake: &neha_record::state::RunView, label: &str) {
    assert_eq!(
        wake.external_taint,
        Some(true),
        "{label}: unattended wake stays externally tainted"
    );
    assert!(!wake.origin_attended, "{label}: unattended wake");
    assert_eq!(
        state.local_trust_tier(wake),
        LocalTrustTier::UnattendedExternal,
        "{label}: local trust tier"
    );
}

#[tokio::test]
async fn legacy_process_wake_self_heals_the_incident_chain_for_unknown_and_tainted_legacy_runs() {
    use neha::record::{ApprovalMode, ApprovalReason, LocalExecutionPolicy};
    use neha_bot::run::journal::{ApprovalPlan, plan_approval_async};
    use neha_record::state::StateCollections as _;

    for legacy_taint in [None, Some(true)] {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let hosted = Id::new();
        let local = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let clean_msg = Id::new();
        let origin_run = Id::new();
        let legacy_wake = Id::new();
        let upgraded_wake = Id::new();

        let mut base = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": hosted,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/hosted",
                    "sharing": "shared",
                    "space": true,
                }),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": local,
                    "owner": owner,
                    "kind": "local",
                    "workspace": "/tmp/local",
                    "name": "laptop",
                    "sharing": "shared",
                }),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Dev",
                    "computer": hosted,
                    "chat": chat,
                }),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::ComputerGrantAdded,
                Author::User(owner),
                json!({"computer": local, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": clean_msg, "chat": chat, "text": "build the app"}),
            ),
        ];
        base.extend(clean_user_run_events(
            origin_run, clean_msg, bot, chat, owner,
        ));
        space
            .record(Id::new(), "legacy-incident-setup", base, json!({}))
            .await;

        let legacy_cmd = wake_command(hosted, "180", ENDED_WAKE_TAG).0;
        let (_, legacy_fp) = wake_command(hosted, "180", ENDED_WAKE_TAG);
        space
            .record(
                legacy_cmd,
                &legacy_fp,
                legacy_wake_events(LegacyWakeSpec {
                    run: legacy_wake,
                    command: legacy_cmd,
                    session: "180",
                    message: clean_msg,
                    bot,
                    chat,
                    owner,
                    external_taint: legacy_taint,
                    finish: true,
                }),
                json!({}),
            )
            .await;

        let upgraded_cmd = wake_command(hosted, "181", ENDED_WAKE_TAG).0;
        let (_, upgraded_fp) = wake_command(hosted, "181", ENDED_WAKE_TAG);
        space
            .record(
                upgraded_cmd,
                &upgraded_fp,
                legacy_wake_events(LegacyWakeSpec {
                    run: upgraded_wake,
                    command: upgraded_cmd,
                    session: "181",
                    message: clean_msg,
                    bot,
                    chat,
                    owner,
                    external_taint: Some(true),
                    finish: true,
                }),
                json!({}),
            )
            .await;

        for (session, origin, tainted) in [
            ("180", origin_run, false),
            ("181", legacy_wake, true),
            ("184", upgraded_wake, false),
        ] {
            insert_process(
                &space,
                ProcessSeed {
                    computer: hosted,
                    session,
                    bot,
                    chat,
                    owner,
                    origin_message: clean_msg,
                    origin_run: Some(origin),
                    externally_tainted: tainted,
                },
            )
            .await;
        }
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), hosted, "184", ended_wake())
                .await
                .queued_bot(),
            Some(bot)
        );
        let wake_id = {
            let state = space.state.read().unwrap();
            let wake = process_wake_for_session(&state, "184");
            assert_watched_wake(
                &state,
                wake,
                true,
                &format!("legacy external_taint {legacy_taint:?}"),
            );
            wake.id
        };
        assert!(
            neha_record::state::taint::run_external_tainted(
                &space.plane.store,
                &space.state,
                wake_id,
            )
            .await,
            "self-healed wake must keep external taint for Auto review and automation_create"
        );

        let (frames, _incoming) = tokio::sync::mpsc::channel(1);
        space.plane.links.connect(
            local,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
        );
        {
            let mut state = space.state.write().unwrap();
            state.insert_first_use_allowed((bot, owner, local));
            state
                .computers
                .get_mut(&local)
                .expect("local")
                .execution_policy = Some(LocalExecutionPolicy::AskFirst);
        }
        let log = run_log_for(&space, chat, bot, owner, wake_id);
        let shell_call = crate::commands::fixtures::call(
            "shell",
            json!({"command": "cargo test", "computer": local}),
        );
        for mode in [ApprovalMode::Standard, ApprovalMode::NeverAsk] {
            space
                .state
                .write()
                .unwrap()
                .approval_modes
                .insert(owner, mode);
            assert!(
                matches!(
                    plan_approval_async(&log, &shell_call).await.unwrap(),
                    ApprovalPlan::Allow(_)
                ),
                "{mode:?}: self-healed legacy wake must not raise a hard Local card"
            );
        }
        space
            .state
            .write()
            .unwrap()
            .approval_modes
            .insert(owner, ApprovalMode::Auto);
        match plan_approval_async(&log, &shell_call).await.unwrap() {
            ApprovalPlan::Wait(card) => {
                assert_eq!(card.reason, ApprovalReason::Review);
                assert!(card.auto_review);
                assert!(card.review_only);
            }
            _ => panic!("expected Auto review-only card for self-healed legacy wake"),
        }

        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session: "187",
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: Some(wake_id),
                externally_tainted: false,
            },
        )
        .await;
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), hosted, "187", ended_wake())
                .await
                .queued_bot(),
            Some(bot)
        );
        let state = space.state.read().unwrap();
        let next = process_wake_for_session(&state, "187");
        assert_watched_wake(&state, next, true, "next hop after self-heal");
    }
}

#[tokio::test]
async fn legacy_process_wake_lineage_crosses_hosted_and_granted_local_without_session_collision() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let local = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let origin_run = Id::new();

    let mut base = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/local",
                "name": "laptop",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Dev",
                "computer": hosted,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::ComputerGrantAdded,
            Author::User(owner),
            json!({"computer": local, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": clean_msg, "chat": chat, "text": "build the app"}),
        ),
    ];
    base.extend(clean_user_run_events(
        origin_run, clean_msg, bot, chat, owner,
    ));
    space
        .record(Id::new(), "cross-machine-setup", base, json!({}))
        .await;

    // The exact host command fingerprint wins over a colliding Local "181"
    // row; the legacy wake stays hot with external_taint=None.
    let hosted_wake = Id::new();
    let hosted_cmd = wake_command(hosted, "181", ENDED_WAKE_TAG).0;
    let (_, hosted_fp) = wake_command(hosted, "181", ENDED_WAKE_TAG);
    space
        .record(
            hosted_cmd,
            &hosted_fp,
            legacy_wake_events(LegacyWakeSpec {
                run: hosted_wake,
                command: hosted_cmd,
                session: "181",
                message: clean_msg,
                bot,
                chat,
                owner,
                external_taint: None,
                finish: false,
            }),
            json!({}),
        )
        .await;

    // A non-`process-wake:` fingerprint at the wake command fails closed
    // directly rather than falling back to owner rows.
    let collision_wake = Id::new();
    let collision_cmd = wake_command(local, "181", ENDED_WAKE_TAG).0;
    space
        .record(
            collision_cmd,
            "unrelated-command",
            legacy_wake_events(LegacyWakeSpec {
                run: collision_wake,
                command: collision_cmd,
                session: "181",
                message: clean_msg,
                bot,
                chat,
                owner,
                external_taint: None,
                finish: true,
            }),
            json!({}),
        )
        .await;

    // A trimmed command with one unique session match falls back safely.
    let unique_wake = Id::new();
    let unique_cmd = wake_command(hosted, "182", ENDED_WAKE_TAG).0;
    space
        .record(
            Id::new(),
            "legacy-trimmed-setup",
            legacy_wake_events(LegacyWakeSpec {
                run: unique_wake,
                command: unique_cmd,
                session: "182",
                message: clean_msg,
                bot,
                chat,
                owner,
                external_taint: None,
                finish: true,
            }),
            json!({}),
        )
        .await;

    for (computer, session, origin_run_id) in [
        (hosted, "181", Some(origin_run)),
        (local, "181", None),
        (local, "current-point", Some(hosted_wake)),
        (local, "current-collision", Some(collision_wake)),
        (hosted, "182", Some(origin_run)),
        (local, "current-fallback", Some(unique_wake)),
    ] {
        insert_process(
            &space,
            ProcessSeed {
                computer,
                session,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: origin_run_id,
                externally_tainted: false,
            },
        )
        .await;
    }

    for session in ["current-point", "current-collision", "current-fallback"] {
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), local, session, ended_wake())
                .await
                .queued_bot(),
            Some(bot),
            "{session}: wake admits"
        );
    }

    let state = space.state.read().unwrap();
    assert_watched_wake(
        &state,
        process_wake_for_session(&state, "current-point"),
        true,
        "hosted fingerprint with Local session collision",
    );
    assert_watched_wake(
        &state,
        process_wake_for_session(&state, "current-fallback"),
        true,
        "trimmed command with unique session fallback",
    );
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "current-collision"),
        "trimmed command with cross-computer session collision",
    );
}

#[tokio::test]
async fn legacy_process_wake_lineage_refuses_watcher_webhook_and_schedule_ancestors() {
    use neha::record::{AutomationSchedule, AutomationTrigger, AutomationWatch, AutomationWebhook};

    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let origin_run = Id::new();
    let watcher_work = Id::new();
    let webhook_work = Id::new();
    let schedule_work = Id::new();
    let at = neha::time::Timestamp::UNIX_EPOCH;

    let mut base = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Dev",
                "computer": hosted,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": clean_msg, "chat": chat, "text": "check status"}),
        ),
    ];
    base.extend(clean_user_run_events(
        origin_run, clean_msg, bot, chat, owner,
    ));
    space
        .record(Id::new(), "automation-boundary-setup", base, json!({}))
        .await;

    let configs = [
        (
            "watcher",
            watcher_work,
            AutomationTrigger::Watch(AutomationWatch {
                command: "cat status".to_owned(),
                every_seconds: 900,
            }),
        ),
        (
            "webhook",
            webhook_work,
            AutomationTrigger::Webhook(AutomationWebhook::default()),
        ),
        (
            "schedule",
            schedule_work,
            AutomationTrigger::Schedule(AutomationSchedule {
                at: None,
                every_seconds: Some(300),
                daily: None,
                weekly: None,
                monthly: None,
                workdays: None,
            }),
        ),
    ];
    for (name, work, trigger) in configs {
        let ancestor_run = Id::new();
        let legacy_wake = Id::new();
        let p1 = format!("{name}-p1");
        let p2 = format!("{name}-p2");
        let ancestor_command = if name == "watcher" {
            neha_record::state::taint::watcher_trigger_command(work, at)
        } else {
            Id::new()
        };
        let mut queued = json!({
            "run": ancestor_run,
            "chat": chat,
            "bot": bot,
            "command": ancestor_command,
            "message": clean_msg,
            "origin": RunOrigin::Automation,
            "automation": work,
            "quiet": false,
            "external_taint": true,
        });
        if name != "webhook" {
            queued["automation_scheduled_at"] = json!(at);
        }
        let mut drafts = vec![
            EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": ancestor_run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": clean_msg,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({
                    "run": ancestor_run,
                    "status": "succeeded",
                    "tainted": true,
                    "external_taint": true,
                    "subagents_pending": false,
                }),
            )
            .acting(owner),
        ];
        drafts.extend(legacy_wake_events(LegacyWakeSpec {
            run: legacy_wake,
            command: wake_command(hosted, &p1, ENDED_WAKE_TAG).0,
            session: &p1,
            message: clean_msg,
            bot,
            chat,
            owner,
            external_taint: None,
            finish: true,
        }));
        space
            .record(
                Id::new(),
                &format!("automation-boundary-{name}"),
                drafts,
                json!({}),
            )
            .await;
        {
            let mut state = space.state.write().unwrap();
            state.automation.insert(
                work,
                neha_record::state::AutomationView {
                    work,
                    bot,
                    conversation: chat,
                    creator: owner,
                    name: name.to_owned(),
                    trigger,
                    prompt: "check".to_owned(),
                    prompt_author: Some(owner),
                    time_zone: "UTC".to_owned(),
                    paused: false,
                    done: false,
                    next_due: None,
                    failures: 0,
                    seq: Seq::from_i64(1).unwrap(),
                    trigger_generation: 0,
                    last_failed_run: None,
                    fingerprint: None,
                    can_manage: None,
                    workday_calendar_known: None,
                    webhook_secret_configured: false,
                    webhook_queued_count: 0,
                },
            );
        }
        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session: &p1,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: Some(ancestor_run),
                externally_tainted: false,
            },
        )
        .await;
        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session: &p2,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: Some(legacy_wake),
                externally_tainted: false,
            },
        )
        .await;
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), hosted, &p2, ended_wake())
                .await
                .queued_bot(),
            Some(bot),
            "{name}: wake admits"
        );
        let state = space.state.read().unwrap();
        assert_unattended_wake(
            &state,
            process_wake_for_session(&state, &p2),
            &format!("{name} ancestor"),
        );
    }
}

#[tokio::test]
async fn legacy_process_wake_lineage_refuses_bot_handoff_ancestor() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let bot_a = Id::new();
    let bot_b = Id::new();
    let chat_a = Id::new();
    let chat_b = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let source_run = Id::new();
    let handoff_msg = Id::new();
    let handoff_run = Id::new();
    let handoff_cmd = Id::new();

    let base = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot_a,
                "owner": owner,
                "name": "Alpha",
                "computer": hosted,
                "chat": chat_a,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat_a, "owner": owner, "bot": bot_a}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot_b,
                "owner": owner,
                "name": "Beta",
                "computer": hosted,
                "chat": chat_b,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat_b, "owner": owner, "bot": bot_b}),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Solo Ops"}),
        ),
        EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({
                "group": group,
                "member": {"kind": "bot", "id": bot_a},
                "added_by": owner,
            }),
        ),
        EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({
                "group": group,
                "member": {"kind": "bot", "id": bot_b},
                "added_by": owner,
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": root_msg,
                "chat": group,
                "text": "coordinate this task",
                "mentions": [bot_a],
                "runs": [source_run],
            }),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot_a),
            json!({
                "run": source_run,
                "chat": group,
                "bot": bot_a,
                "command": Id::new(),
                "message": root_msg,
                "settles_command": false,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot_a),
            json!({
                "message": handoff_msg,
                "chat": group,
                "reply_to": root_msg,
                "text": "handing off to Beta",
                "mentions": [bot_b],
                "run": source_run,
                "runs": [handoff_run],
                "handoff": {
                    "root": root_msg,
                    "hop": 1,
                    "path": [bot_a, bot_b],
                    "command": handoff_cmd,
                },
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot_b),
            json!({
                "run": handoff_run,
                "chat": group,
                "bot": bot_b,
                "command": handoff_cmd,
                "message": handoff_msg,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot_b),
            json!({
                "run": handoff_run,
                "chat": group,
                "bot": bot_b,
                "command": handoff_cmd,
                "message": handoff_msg,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot_b),
            json!({
                "run": handoff_run,
                "status": "succeeded",
                "tainted": false,
                "external_taint": false,
                "subagents_pending": false,
            }),
        )
        .acting(owner),
    ];
    space
        .record(Id::new(), "legacy-handoff-setup", base, json!({}))
        .await;

    let legacy_wake = Id::new();
    space
        .record(
            Id::new(),
            "legacy-handoff-wake",
            legacy_wake_events(LegacyWakeSpec {
                run: legacy_wake,
                command: wake_command(hosted, "handoff-p1", ENDED_WAKE_TAG).0,
                session: "handoff-p1",
                message: handoff_msg,
                bot: bot_b,
                chat: group,
                owner,
                external_taint: None,
                finish: true,
            }),
            json!({}),
        )
        .await;
    for (session, origin_run_id) in [
        ("handoff-p1", Some(handoff_run)),
        ("handoff-p2", Some(legacy_wake)),
    ] {
        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session,
                bot: bot_b,
                chat: group,
                owner,
                origin_message: handoff_msg,
                origin_run: origin_run_id,
                externally_tainted: false,
            },
        )
        .await;
    }
    assert_eq!(
        enqueue(
            space.deps().plane.as_ref(),
            hosted,
            "handoff-p2",
            ended_wake()
        )
        .await
        .queued_bot(),
        Some(bot_b)
    );
    let state = space.state.read().unwrap();
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "handoff-p2"),
        "bot handoff ancestor",
    );
}

#[tokio::test]
async fn legacy_process_wake_lineage_refuses_ssh_and_foreign_local_ancestors() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let other = Id::new();
    let hosted = Id::new();
    let local = Id::new();
    let ssh = Id::new();
    let foreign_local = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let origin_run = Id::new();

    let mut base = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(other),
            json!({"display_name": "Bob", "is_admin": false}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": local,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/local",
                "name": "laptop",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": ssh,
                "owner": owner,
                "kind": "ssh",
                "workspace": "/srv",
                "sharing": "shared",
                "ssh": {
                    "host": "build.example.com",
                    "port": 22,
                    "username": "ada",
                    "host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                    "auth_kind": "private_key",
                    "read_only": false,
                },
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(other),
            json!({
                "computer": foreign_local,
                "owner": other,
                "kind": "local",
                "workspace": "/tmp/foreign",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Dev",
                "computer": hosted,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::ComputerGrantAdded,
            Author::User(owner),
            json!({"computer": local, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": clean_msg, "chat": chat, "text": "check this"}),
        ),
    ];
    base.extend(clean_user_run_events(
        origin_run, clean_msg, bot, chat, owner,
    ));
    space
        .record(Id::new(), "legacy-cross-computer-setup", base, json!({}))
        .await;

    let ssh_wake = Id::new();
    let foreign_wake = Id::new();
    let mut wake_drafts = legacy_wake_events(LegacyWakeSpec {
        run: ssh_wake,
        command: wake_command(ssh, "ssh-p1", ENDED_WAKE_TAG).0,
        session: "ssh-p1",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    });
    wake_drafts.extend(legacy_wake_events(LegacyWakeSpec {
        run: foreign_wake,
        command: wake_command(foreign_local, "foreign-p1", ENDED_WAKE_TAG).0,
        session: "foreign-p1",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    }));
    space
        .record(
            Id::new(),
            "legacy-cross-computer-wakes",
            wake_drafts,
            json!({}),
        )
        .await;
    for (computer, session, origin_run_id) in [
        (ssh, "ssh-p1", Some(origin_run)),
        (foreign_local, "foreign-p1", Some(origin_run)),
        (local, "current-ssh", Some(ssh_wake)),
        (local, "current-foreign", Some(foreign_wake)),
    ] {
        insert_process(
            &space,
            ProcessSeed {
                computer,
                session,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: origin_run_id,
                externally_tainted: false,
            },
        )
        .await;
    }
    for session in ["current-ssh", "current-foreign"] {
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), local, session, ended_wake())
                .await
                .queued_bot(),
            Some(bot),
            "{session}: wake admits"
        );
    }
    let state = space.state.read().unwrap();
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "current-ssh"),
        "SSH ancestor across a Local wake",
    );
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "current-foreign"),
        "foreign Local ancestor across an owner Local wake",
    );
}

#[tokio::test]
async fn legacy_process_wake_lineage_fails_closed_for_missing_and_old_rows() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let origin_run = Id::new();

    let mut base = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Dev",
                "computer": hosted,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": clean_msg, "chat": chat, "text": "build the app"}),
        ),
    ];
    base.extend(clean_user_run_events(
        origin_run, clean_msg, bot, chat, owner,
    ));
    space
        .record(Id::new(), "legacy-missing-setup", base, json!({}))
        .await;

    let missing_wake = Id::new();
    let old_wake = Id::new();
    let pointed_wake = Id::new();
    let mut wake_drafts = legacy_wake_events(LegacyWakeSpec {
        run: missing_wake,
        command: wake_command(hosted, "missing-p1", ENDED_WAKE_TAG).0,
        session: "missing-p1",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    });
    wake_drafts.extend(legacy_wake_events(LegacyWakeSpec {
        run: old_wake,
        command: wake_command(hosted, "old-p1", ENDED_WAKE_TAG).0,
        session: "old-p1",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    }));
    space
        .record(Id::new(), "legacy-missing-wakes", wake_drafts, json!({}))
        .await;
    let pointed_cmd = wake_command(hosted, "missing-pointed", ENDED_WAKE_TAG).0;
    let (_, pointed_fp) = wake_command(hosted, "missing-pointed", ENDED_WAKE_TAG);
    space
        .record(
            pointed_cmd,
            &pointed_fp,
            legacy_wake_events(LegacyWakeSpec {
                run: pointed_wake,
                command: pointed_cmd,
                session: "missing-pointed",
                message: clean_msg,
                bot,
                chat,
                owner,
                external_taint: None,
                finish: true,
            }),
            json!({}),
        )
        .await;

    for (session, origin_run_id) in [
        ("old-p1", None),
        ("current-missing", Some(missing_wake)),
        ("current-old", Some(old_wake)),
        ("current-pointed", Some(pointed_wake)),
    ] {
        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: origin_run_id,
                externally_tainted: false,
            },
        )
        .await;
    }
    for session in ["current-missing", "current-old", "current-pointed"] {
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), hosted, session, ended_wake())
                .await
                .queued_bot(),
            Some(bot),
            "{session}: wake admits"
        );
    }
    let state = space.state.read().unwrap();
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "current-missing"),
        "missing predecessor process row",
    );
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "current-old"),
        "predecessor row without origin_run_id",
    );
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "current-pointed"),
        "pointed predecessor row missing from the process table",
    );
}

#[tokio::test]
async fn legacy_process_wake_lineage_rejects_cycles_and_walks_at_most_32_hops() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let origin_run = Id::new();

    let mut drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Dev",
                "computer": hosted,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": clean_msg, "chat": chat, "text": "walk the chain"}),
        ),
    ];
    drafts.extend(clean_user_run_events(
        origin_run, clean_msg, bot, chat, owner,
    ));

    let cycle_a = Id::new();
    let cycle_b = Id::new();
    drafts.extend(legacy_wake_events(LegacyWakeSpec {
        run: cycle_a,
        command: wake_command(hosted, "cycle-a", ENDED_WAKE_TAG).0,
        session: "cycle-a",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    }));
    drafts.extend(legacy_wake_events(LegacyWakeSpec {
        run: cycle_b,
        command: wake_command(hosted, "cycle-b", ENDED_WAKE_TAG).0,
        session: "cycle-b",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    }));
    let mut rows: Vec<(String, Option<Id>)> = vec![
        ("cycle-a".to_owned(), Some(cycle_b)),
        ("cycle-b".to_owned(), Some(cycle_a)),
        ("cycle-current".to_owned(), Some(cycle_a)),
    ];
    for (prefix, hops) in [
        ("depth-31", 31usize),
        ("depth-32", 32usize),
        ("depth-33", 33usize),
    ] {
        let mut chain = Vec::new();
        for index in 0..hops {
            let wake_run = Id::new();
            let session = format!("{prefix}-{index}");
            drafts.extend(legacy_wake_events(LegacyWakeSpec {
                run: wake_run,
                command: wake_command(hosted, &session, ENDED_WAKE_TAG).0,
                session: &session,
                message: clean_msg,
                bot,
                chat,
                owner,
                external_taint: None,
                finish: true,
            }));
            let origin = if index == 0 {
                origin_run
            } else {
                chain[index - 1]
            };
            rows.push((session, Some(origin)));
            chain.push(wake_run);
        }
        rows.push((
            format!("{prefix}-current"),
            Some(*chain.last().expect("non-empty chain")),
        ));
    }
    space
        .record(Id::new(), "legacy-depth-setup", drafts, json!({}))
        .await;
    for (session, origin_run_id) in &rows {
        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: *origin_run_id,
                externally_tainted: false,
            },
        )
        .await;
    }
    for session in [
        "cycle-current",
        "depth-31-current",
        "depth-32-current",
        "depth-33-current",
    ] {
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), hosted, session, ended_wake())
                .await
                .queued_bot(),
            Some(bot),
            "{session}: wake admits"
        );
    }
    let state = space.state.read().unwrap();
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "cycle-current"),
        "cyclic lineage",
    );
    assert_watched_wake(
        &state,
        process_wake_for_session(&state, "depth-31-current"),
        true,
        "31-hop lineage",
    );
    assert_watched_wake(
        &state,
        process_wake_for_session(&state, "depth-32-current"),
        true,
        "32-hop lineage",
    );
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "depth-33-current"),
        "33-hop lineage beyond the 32-hop bound",
    );
}

#[tokio::test]
async fn legacy_process_wake_lineage_traverses_subagent_ancestors() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let origin_run = Id::new();
    let subagent_run = Id::new();
    let subagent = Id::new();

    let mut drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Dev",
                "computer": hosted,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": clean_msg, "chat": chat, "text": "delegate and build"}),
        ),
    ];
    drafts.extend(clean_user_run_events(
        origin_run, clean_msg, bot, chat, owner,
    ));
    drafts.extend([
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": subagent_run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": clean_msg,
                "origin": RunOrigin::Subagent,
                "subagent": subagent,
                "subagent_parent": origin_run,
                "input": "delegate the work",
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": subagent_run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": clean_msg,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({
                "run": subagent_run,
                "status": "succeeded",
                "tainted": false,
                "external_taint": false,
                "subagents_pending": false,
            }),
        )
        .acting(owner),
    ]);
    space
        .record(Id::new(), "legacy-subagent-setup", drafts, json!({}))
        .await;

    let legacy_wake = Id::new();
    let legacy_cmd = wake_command(hosted, "sub-p0", ENDED_WAKE_TAG).0;
    let (_, legacy_fp) = wake_command(hosted, "sub-p0", ENDED_WAKE_TAG);
    space
        .record(
            legacy_cmd,
            &legacy_fp,
            legacy_wake_events(LegacyWakeSpec {
                run: legacy_wake,
                command: legacy_cmd,
                session: "sub-p0",
                message: clean_msg,
                bot,
                chat,
                owner,
                external_taint: None,
                finish: true,
            }),
            json!({}),
        )
        .await;
    for (session, origin_run_id, tainted) in [
        ("sub-p0", Some(subagent_run), true),
        ("sub-p1", Some(legacy_wake), false),
    ] {
        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: origin_run_id,
                externally_tainted: tainted,
            },
        )
        .await;
    }
    assert_eq!(
        enqueue(space.deps().plane.as_ref(), hosted, "sub-p1", ended_wake())
            .await
            .queued_bot(),
        Some(bot)
    );
    let state = space.state.read().unwrap();
    assert_watched_wake(
        &state,
        process_wake_for_session(&state, "sub-p1"),
        true,
        "legacy lineage through a cold Subagent",
    );
}

#[tokio::test]
async fn legacy_process_wake_trimmed_fallback_prevents_aliasing_and_verifies_wake_tags() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let hosted = Id::new();
    let other_computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let clean_msg = Id::new();
    let origin_run = Id::new();

    let mut base = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": hosted,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/hosted",
                "sharing": "shared",
                "space": true,
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Dev",
                "computer": hosted,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": clean_msg, "chat": chat, "text": "build and watch"}),
        ),
    ];
    base.extend(clean_user_run_events(
        origin_run, clean_msg, bot, chat, owner,
    ));
    space
        .record(Id::new(), "legacy-trimmed-hardening-setup", base, json!({}))
        .await;

    // (a) A non-`process-wake:` command record fails closed even when `hosted`
    // owns the unique owner-scoped session row matching `nonwake-1`.
    let nonwake_run = Id::new();
    let nonwake_cmd = wake_command(hosted, "nonwake-1", ENDED_WAKE_TAG).0;
    space
        .record(
            nonwake_cmd,
            "not-a-process-wake",
            legacy_wake_events(LegacyWakeSpec {
                run: nonwake_run,
                command: nonwake_cmd,
                session: "nonwake-1",
                message: clean_msg,
                bot,
                chat,
                owner,
                external_taint: None,
                finish: true,
            }),
            json!({}),
        )
        .await;

    // (b) A trimmed `commands` row whose command id was derived for another
    // Computer must not alias onto `hosted`'s unique `"alias-1"` row.
    let alias_run = Id::new();
    let alias_cmd = wake_command(other_computer, "alias-1", ENDED_WAKE_TAG).0;
    // (c) Trimmed `commands` rows for a valid WatchFired wake (`watch-7`) and
    // a reconciled exit wake (`ended-reconciled`) self-heal when their
    // deterministic command ids match `hosted`.
    let watch_run = Id::new();
    let watch_cmd = wake_command(hosted, "watch-1", "watch-7").0;
    let reconciled_run = Id::new();
    let reconciled_cmd = wake_command(hosted, "reconciled-1", "ended-reconciled").0;

    let mut trimmed_drafts = legacy_wake_events(LegacyWakeSpec {
        run: alias_run,
        command: alias_cmd,
        session: "alias-1",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    });
    trimmed_drafts.extend(legacy_wake_events_with_input(
        LegacyWakeSpec {
            run: watch_run,
            command: watch_cmd,
            session: "watch-1",
            message: clean_msg,
            bot,
            chat,
            owner,
            external_taint: None,
            finish: true,
        },
        "[background process watch-1]\n\
         A background process you started has gone quiet.\n\
         Command: cargo test\n\
         Watch: 7 fired after 30 seconds without output.\n"
            .to_owned(),
    ));
    trimmed_drafts.extend(legacy_wake_events(LegacyWakeSpec {
        run: reconciled_run,
        command: reconciled_cmd,
        session: "reconciled-1",
        message: clean_msg,
        bot,
        chat,
        owner,
        external_taint: None,
        finish: true,
    }));
    space
        .record(
            Id::new(),
            "legacy-trimmed-hardening-wakes",
            trimmed_drafts,
            json!({}),
        )
        .await;

    for (session, origin_run_id) in [
        ("nonwake-1", Some(origin_run)),
        ("nonwake-current", Some(nonwake_run)),
        ("alias-1", Some(origin_run)),
        ("alias-current", Some(alias_run)),
        ("watch-1", Some(origin_run)),
        ("watch-current", Some(watch_run)),
        ("reconciled-1", Some(origin_run)),
        ("reconciled-current", Some(reconciled_run)),
    ] {
        insert_process(
            &space,
            ProcessSeed {
                computer: hosted,
                session,
                bot,
                chat,
                owner,
                origin_message: clean_msg,
                origin_run: origin_run_id,
                externally_tainted: false,
            },
        )
        .await;
    }

    for session in [
        "nonwake-current",
        "alias-current",
        "watch-current",
        "reconciled-current",
    ] {
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), hosted, session, ended_wake())
                .await
                .queued_bot(),
            Some(bot),
            "{session}: wake admits"
        );
    }

    let state = space.state.read().unwrap();
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "nonwake-current"),
        "non-process-wake command record with unique owner session row",
    );
    assert_unattended_wake(
        &state,
        process_wake_for_session(&state, "alias-current"),
        "trimmed command for another Computer aliasing hosted session id",
    );
    assert_watched_wake(
        &state,
        process_wake_for_session(&state, "watch-current"),
        true,
        "trimmed WatchFired wake with matching watch-7 command id",
    );
    assert_watched_wake(
        &state,
        process_wake_for_session(&state, "reconciled-current"),
        true,
        "trimmed reconciled exit wake with matching ended-reconciled command id",
    );
}

#[tokio::test]
async fn http_browser_secret_fills_force_one_time_approval_and_denied_calls_stay_denied() {
    use neha::record::{ApprovalReason, ComputerSharing, RunStatus};
    use neha::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate};
    use neha_bot::run::journal::{ApprovalPlan, PAYMENT_CARD_HTTP_REFUSAL, plan_approval_async};
    use neha_record::state::{ActionView, ChatView, DeniedCallKey};

    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let mut bot = crate::commands::fixtures::bot_view();
    bot.owner = owner;
    bot.computer = computer;
    bot.chat = Id::new();
    let mut run = crate::commands::fixtures::run_view(None);
    run.id = Id::new();
    run.bot = bot.id;
    run.chat = bot.chat;
    run.acting = owner;
    run.computer = Some(computer);
    run.status = RunStatus::Running;
    let computer_view = neha_record::entities::recorded_computer(
        computer,
        owner,
        "hosted".to_owned(),
        "/workspace".to_owned(),
        "Cloud".to_owned(),
        ComputerSharing::Exclusive,
        false,
        None,
        None,
        None,
    )
    .expect("a Computer view");
    {
        let mut state = space.state.write().expect("the Space state");
        state.computers.insert(computer, computer_view);
        state.computer_order.push(computer);
        state.chats.insert(
            bot.chat,
            serde_json::from_value::<ChatView>(json!({
                "id": bot.chat,
                "owner": owner,
                "bot": bot.id,
            }))
            .unwrap(),
        );
        state.bots.insert(bot.id, bot.clone());
        run.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: neha::tool::BROWSER_SNAPSHOT.to_owned(),
            arguments: json!({}),
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: "URL: http://127.0.0.1:8080/login\nTitle: Login".to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        });
        state.runs.insert(run.id, run.clone());
        state.attended_runs.insert(run.id);
    }
    space
        .record(
            Id::new(),
            "user-joined",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
            json!({}),
        )
        .await;
    for (name, template, schema, field, value) in [
        (
            "new-login",
            VaultTemplate::Login,
            VaultSchema::login(),
            "password",
            "s3cr3t",
        ),
        (
            "saved-card",
            VaultTemplate::Card,
            VaultSchema::card(),
            "card_number",
            "4242424242424242",
        ),
    ] {
        let entry = Id::new();
        let sealed = Id::new();
        let plaintext = neha::vault::encode_secret_values(
            Some(&schema),
            &std::collections::BTreeMap::from([(field.to_owned(), value.to_owned())]),
        )
        .expect("the secret values encode");
        let ciphertext = space
            .plane
            .secrets
            .seal_vault_value(entry, owner, sealed, &plaintext)
            .unwrap();
        let saved = neha::record::VaultSaved {
            entry,
            owner,
            kind: VaultKind::Secret,
            name: name.to_owned(),
            label: name.to_owned(),
            hint: String::new(),
            bots: VaultBots::All,
            request: None,
            replaced: None,
            sealed: Some(sealed),
            template: Some(template),
            schema: None,
            values: None,
            ephemeral_run: None,
        };
        space
            .record_with_vault(
                Id::new(),
                "vault-saved",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(owner),
                        serde_json::to_value(saved).unwrap(),
                    )
                    .at_version(2)
                    .acting(owner),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry,
                    owner,
                    sealed,
                    ciphertext,
                }],
            )
            .await;
    }

    let fill_arguments = json!({
        "actions": [{
            "kind": "fill_secret",
            "target": "@e1",
            "entry": "new-login",
            "field": "password"
        }]
    });
    let log = run_log_for(&space, bot.chat, bot.id, owner, run.id);
    let plan = plan_approval_async(
        &log,
        &crate::commands::fixtures::call("browser_act", fill_arguments.clone()),
    )
    .await
    .expect("the plan resolves");
    let card = match plan {
        ApprovalPlan::Wait(card) => card,
        ApprovalPlan::Refuse(reason) => panic!("refused: {reason}"),
        ApprovalPlan::Allow(_) => panic!("allowed without a card"),
    };
    assert_eq!(card.reason, ApprovalReason::Review);
    assert_eq!(
        card.http_fill_origin.as_deref(),
        Some("http://127.0.0.1:8080")
    );
    assert!(card.lasting_scope.is_none());
    assert!(!card.auto_review);
    assert!(!card.review_only);

    let card_arguments = json!({
        "actions": [{
            "kind": "fill_secret",
            "target": "@e1",
            "entry": "saved-card",
            "field": "card_number"
        }]
    });
    match plan_approval_async(
        &log,
        &crate::commands::fixtures::call("browser_act", card_arguments),
    )
    .await
    .expect("the plan resolves")
    {
        ApprovalPlan::Refuse(reason) => assert_eq!(reason, PAYMENT_CARD_HTTP_REFUSAL),
        _ => panic!("a payment card on HTTP must refuse"),
    }

    // A denied HTTP fill cannot be retried in the same Run.
    space
        .state
        .write()
        .expect("the Space state")
        .run_denied_calls
        .entry(run.id)
        .or_default()
        .push(DeniedCallKey {
            tool: "browser_act".to_owned(),
            server: None,
            arguments: fill_arguments.clone(),
        });
    let log = run_log_for(&space, bot.chat, bot.id, owner, run.id);
    match plan_approval_async(
        &log,
        &crate::commands::fixtures::call("browser_act", fill_arguments),
    )
    .await
    .expect("the plan resolves")
    {
        ApprovalPlan::Refuse(reason) => assert!(
            reason.contains("already tried this action and the user denied it"),
            "{reason}"
        ),
        _ => panic!("a denied HTTP fill must not ask again"),
    }
}
