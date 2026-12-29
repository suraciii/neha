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
use neha_bot::run::process_wake::{WakeKind, WakeOutcome, enqueue};
use neha_bot::run::{
    HistoryScope, McpCatalog, THREAD_PREVIEW_BYTES_FOR_TEST, answer, chat_closed_refusal_for_test,
    chat_group_refusal_for_test, group_refusal_for_test,
};
use neha_record::state::{SharedState, State};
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

    assert_eq!(answer, group_refusal_for_test());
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

    let reply = answer(store.backend().as_ref(), &state, &scope, &mcp, &request)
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
    let answer = answer(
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
    let other = threads
        .iter()
        .find(|thread| thread["thread"] == json!(space.other_root))
        .expect("the other Thread is listed");
    assert!(other.get("task").is_none());
    assert!(other.get("task_state").is_none());
    assert!(other.get("task_title").is_none());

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
            thread: None,
            limit: 20,
            before: None,
        }),
        MemoryCall::GroupSearch(GroupSearchCall {
            terms: vec!["release".to_owned()],
            limit: 10,
        }),
    ] {
        let answer = answer(
            space.projected.backend(),
            &space.state,
            &chat_scope,
            &mcp,
            &request,
        )
        .await
        .unwrap();
        assert_eq!(answer, chat_group_refusal_for_test());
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
async fn process_wake_enqueue_aligns_external_taint_and_trust_with_origin() {
    use neha::record::RunOrigin;
    use neha_bot::process_events::owner_key;
    use neha_bot::run::process_wake::{EndStage, WakeKind, enqueue};
    use neha_record::state::LocalTrustTier;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let other = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let clean_msg = Id::new();
    let clean_origin_run = Id::new();
    let tainted_msg = Id::new();
    let tainted_origin_run = Id::new();
    let shared_msg = Id::new();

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
                // Clean solo Chat Run that finished cleanly (`external_taint: false`).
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
                // Externally tainted solo Chat Run (evicted to cold with `external_taint: true`).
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
                // Shared Group with two members.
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
            ],
            json!({}),
        )
        .await;

    let ended = || WakeKind::Ended {
        exit_code: Some(0),
        signal: None,
        stop_reason: None,
        snapshot: Some("ok\n"),
        stage: EndStage::Confirmed,
    };

    for (session, target_chat, origin_msg) in [
        ("clean-proc", chat, clean_msg),
        ("tainted-proc", chat, tainted_msg),
        ("shared-proc", group, shared_msg),
    ] {
        let mut row = background_row();
        row.session_id = session.to_owned();
        row.computer_id = computer;
        row.bot_id = bot;
        row.chat_id = target_chat;
        row.acting_user_id = owner;
        row.owner_key = owner_key(target_chat, None, owner);
        row.origin_message_id = origin_msg;
        space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), computer, session, ended())
                .await
                .queued_bot(),
            Some(bot),
            "{session} wake must enqueue"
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

    let clean_wake = wake_for("clean-proc");
    assert_eq!(clean_wake.external_taint, Some(false));
    assert!(clean_wake.origin_attended);
    assert_eq!(
        state.local_trust_tier(&clean_wake),
        LocalTrustTier::OwnerWatched
    );
    assert!(
        !neha_bot::computer_access::tainted_outside_computer(&state, &clean_wake),
        "clean solo own-Computer wake starts external-clean"
    );

    let tainted_wake = wake_for("tainted-proc");
    assert_eq!(tainted_wake.external_taint, Some(true));
    assert!(!tainted_wake.origin_attended);
    assert_eq!(
        state.local_trust_tier(&tainted_wake),
        LocalTrustTier::UnattendedExternal
    );
    assert!(
        neha_bot::computer_access::tainted_outside_computer(&state, &tainted_wake),
        "wake from externally tainted Run stays externally tainted"
    );

    let shared_wake = wake_for("shared-proc");
    assert_eq!(shared_wake.external_taint, Some(true));
    assert!(!shared_wake.origin_attended);
    assert_eq!(state.local_trust_tier(&shared_wake), LocalTrustTier::Shared);
}

#[tokio::test]
async fn chained_process_wakes_propagate_evicted_external_taint_and_keep_clean_chains_clean() {
    use neha::record::RunOrigin;
    use neha_bot::process_events::owner_key;
    use neha_bot::run::process_wake::{EndStage, WakeKind, enqueue};
    use neha_record::state::LocalTrustTier;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();

    let clean_chain_msg = Id::new();
    let clean_chain_run1 = Id::new();
    let clean_chain_wake1 = Id::new();

    let tainted_chain_msg = Id::new();
    let tainted_chain_run1 = Id::new();
    let tainted_chain_wake1 = Id::new();

    let subagent_tainted_msg = Id::new();
    let subagent_tainted_run1 = Id::new();
    let subagent_tainted_child = Id::new();

    space
        .record(
            Id::new(),
            "chained-process-wake-taint-setup",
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
                // Chain 1: Run1 (clean, cold) -> Wake1 (ProcessEvent, clean, cold) -> P2 exits.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": clean_chain_msg,
                        "chat": chat,
                        "text": "run build then test",
                        "run": clean_chain_run1,
                        "runs": [clean_chain_run1],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": clean_chain_run1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_chain_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": clean_chain_run1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_chain_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": clean_chain_run1,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": clean_chain_wake1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_chain_msg,
                        "origin": RunOrigin::ProcessEvent,
                        "external_taint": false,
                        "input": "[background process clean-p1]\nended",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": clean_chain_wake1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": clean_chain_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": clean_chain_wake1,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // Chain 2: Run1 (clean, cold) -> Wake1 (ProcessEvent that read web_fetch,
                // persisted external_taint: true, retired to cold SQL) -> P2 exits.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": tainted_chain_msg,
                        "chat": chat,
                        "text": "run build then check docs",
                        "run": tainted_chain_run1,
                        "runs": [tainted_chain_run1],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_chain_run1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": tainted_chain_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_chain_run1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": tainted_chain_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_chain_run1,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_chain_wake1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": tainted_chain_msg,
                        "origin": RunOrigin::ProcessEvent,
                        "external_taint": false,
                        "input": "[background process tainted-p1]\nended",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_chain_wake1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": tainted_chain_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_chain_wake1,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // Chain 3: Run1 (clean, cold) + evicted Subagent anchored to the same
                // message with external_taint: true -> P1 exits.
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": subagent_tainted_msg,
                        "chat": chat,
                        "text": "delegate research and build",
                        "run": subagent_tainted_run1,
                        "runs": [subagent_tainted_run1],
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": subagent_tainted_run1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": subagent_tainted_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": subagent_tainted_run1,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": subagent_tainted_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": subagent_tainted_run1,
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
                        "run": subagent_tainted_child,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": subagent_tainted_msg,
                        "origin": RunOrigin::Subagent,
                        "subagent": Id::new(),
                        "subagent_parent": subagent_tainted_run1,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": subagent_tainted_child,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": subagent_tainted_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": subagent_tainted_child,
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

    // Verify all finished prior runs have retired out of Hot state into cold SQL.
    {
        let state = space.state.read().unwrap();
        for evicted in [
            clean_chain_run1,
            clean_chain_wake1,
            tainted_chain_run1,
            tainted_chain_wake1,
            subagent_tainted_run1,
            subagent_tainted_child,
        ] {
            assert!(
                !state.runs.contains_key(&evicted),
                "prior finished run {evicted} must be evicted to cold SQL"
            );
        }
    }

    let ended = || WakeKind::Ended {
        exit_code: Some(0),
        signal: None,
        stop_reason: None,
        snapshot: Some("done\n"),
        stage: EndStage::Confirmed,
    };

    for (session, origin_msg) in [
        ("clean-p2", clean_chain_msg),
        ("tainted-p2", tainted_chain_msg),
        ("subagent-p1", subagent_tainted_msg),
    ] {
        let mut row = background_row();
        row.session_id = session.to_owned();
        row.computer_id = computer;
        row.bot_id = bot;
        row.chat_id = chat;
        row.acting_user_id = owner;
        row.owner_key = owner_key(chat, None, owner);
        row.origin_message_id = origin_msg;
        space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), computer, session, ended())
                .await
                .queued_bot(),
            Some(bot),
            "{session} wake must enqueue"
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

    let clean_p2 = wake_for("clean-p2");
    assert_eq!(clean_p2.external_taint, Some(false));
    assert!(clean_p2.origin_attended);
    assert_eq!(
        state.local_trust_tier(&clean_p2),
        LocalTrustTier::OwnerWatched
    );

    let tainted_p2 = wake_for("tainted-p2");
    assert_eq!(
        tainted_p2.external_taint,
        Some(true),
        "evicted externally tainted intermediate ProcessEvent wake must taint P2"
    );
    assert!(!tainted_p2.origin_attended);
    assert_eq!(
        state.local_trust_tier(&tainted_p2),
        LocalTrustTier::UnattendedExternal
    );

    let subagent_p1 = wake_for("subagent-p1");
    assert_eq!(
        subagent_p1.external_taint,
        Some(true),
        "evicted externally tainted Subagent anchored to the same message must taint P1"
    );
    assert!(!subagent_p1.origin_attended);
    assert_eq!(
        state.local_trust_tier(&subagent_p1),
        LocalTrustTier::UnattendedExternal
    );
}

#[tokio::test]
async fn origin_run_id_isolates_clean_process_wakes_from_unrelated_anchor_taint() {
    use neha::record::RunOrigin;
    use neha_bot::process_events::owner_key;
    use neha_bot::run::process_wake::{EndStage, WakeKind, enqueue};
    use neha_record::state::LocalTrustTier;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let anchor_msg = Id::new();
    let clean_start_run = Id::new();
    let tainted_sibling_wake = Id::new();
    let tainted_self_wake = Id::new();
    let tainted_parent_run = Id::new();
    let clean_child_of_tainted_parent = Id::new();

    space
        .record(
            Id::new(),
            "origin-run-isolation-setup",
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
                        "bot": bot,
                        "owner": owner,
                        "name": "Neha Dev",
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
                    json!({"message": anchor_msg, "chat": chat, "text": "Run DSH"}),
                ),
                // Clean User Run that started our DSH sessions.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": clean_start_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                        "origin": RunOrigin::User,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": clean_start_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": clean_start_run,
                        "status": "succeeded",
                        "tainted": false,
                        "external_taint": false,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // An unrelated sibling process's wake on the same anchor read external content.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_sibling_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                        "origin": RunOrigin::ProcessEvent,
                        "external_taint": true,
                        "input": "[background process sibling-other]\nwatch fired",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_sibling_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_sibling_wake,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // A prior wake of `dsh-self-tainted` itself read external content.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_self_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                        "origin": RunOrigin::ProcessEvent,
                        "external_taint": true,
                        "input": "[background process dsh-self-tainted]\nwatch fired",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_self_wake,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_self_wake,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                // A clean Subagent child whose parent Run was externally tainted:
                // causal ancestor walk via `subagent_parent` must fail closed.
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_parent_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                        "origin": RunOrigin::User,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_parent_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": tainted_parent_run,
                        "status": "succeeded",
                        "tainted": true,
                        "external_taint": true,
                        "subagents_pending": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": clean_child_of_tainted_parent,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                        "origin": RunOrigin::Subagent,
                        "subagent": Id::new(),
                        "subagent_parent": tainted_parent_run,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": clean_child_of_tainted_parent,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": anchor_msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": clean_child_of_tainted_parent,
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

    let ended = || WakeKind::Ended {
        exit_code: Some(0),
        signal: None,
        stop_reason: None,
        snapshot: Some("done\n"),
        stage: EndStage::Confirmed,
    };

    for (session, origin_run_id, externally_tainted) in [
        ("dsh-clean", Some(clean_start_run), false),
        ("dsh-self-tainted", Some(clean_start_run), false),
        ("dsh-from-tainted", Some(tainted_sibling_wake), false),
        ("dsh-write-tainted", Some(clean_start_run), true),
        ("dsh-missing-origin", Some(Id::new()), false),
        (
            "dsh-from-tainted-subagent-parent",
            Some(clean_child_of_tainted_parent),
            false,
        ),
    ] {
        let mut row = background_row();
        row.session_id = session.to_owned();
        row.computer_id = computer;
        row.bot_id = bot;
        row.chat_id = chat;
        row.acting_user_id = owner;
        row.owner_key = owner_key(chat, None, owner);
        row.origin_message_id = anchor_msg;
        row.origin_run_id = origin_run_id;
        row.externally_tainted = externally_tainted;
        space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
        assert_eq!(
            enqueue(space.deps().plane.as_ref(), computer, session, ended())
                .await
                .queued_bot(),
            Some(bot),
            "{session} wake must enqueue"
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
                            && input.contains("ended")
                    })
            })
            .cloned()
            .unwrap_or_else(|| panic!("missing exit wake for {session}"))
    };

    // 1. Clean DSH process started by clean_start_run stays clean despite tainted sibling wakes.
    let clean = wake_for("dsh-clean");
    assert_eq!(clean.external_taint, Some(false));
    assert!(clean.origin_attended);
    assert_eq!(state.local_trust_tier(&clean), LocalTrustTier::OwnerWatched);

    // 2. Prior tainted wake of the same session still taints its subsequent wakes.
    let self_tainted = wake_for("dsh-self-tainted");
    assert_eq!(self_tainted.external_taint, Some(true));
    assert!(!self_tainted.origin_attended);
    assert_eq!(
        state.local_trust_tier(&self_tainted),
        LocalTrustTier::UnattendedExternal
    );

    // 3. Process started by a tainted Run still fails closed.
    let from_tainted = wake_for("dsh-from-tainted");
    assert_eq!(from_tainted.external_taint, Some(true));
    assert!(!from_tainted.origin_attended);
    assert_eq!(
        state.local_trust_tier(&from_tainted),
        LocalTrustTier::UnattendedExternal
    );

    // 4. Clean process written into by an externally tainted Run (`externally_tainted = true`)
    // fails closed even when `origin_run_id` is clean (prevents process_write taint laundering).
    let write_tainted = wake_for("dsh-write-tainted");
    assert_eq!(write_tainted.external_taint, Some(true));
    assert!(!write_tainted.origin_attended);
    assert_eq!(
        state.local_trust_tier(&write_tainted),
        LocalTrustTier::UnattendedExternal
    );

    // 5. Missing `origin_run_id` row fails closed.
    let missing_origin = wake_for("dsh-missing-origin");
    assert_eq!(missing_origin.external_taint, Some(true));
    assert!(!missing_origin.origin_attended);
    assert_eq!(
        state.local_trust_tier(&missing_origin),
        LocalTrustTier::UnattendedExternal
    );

    // 6. Clean Subagent child whose `subagent_parent` was externally tainted fails closed.
    let from_tainted_parent = wake_for("dsh-from-tainted-subagent-parent");
    assert_eq!(from_tainted_parent.external_taint, Some(true));
    assert!(!from_tainted_parent.origin_attended);
    assert_eq!(
        state.local_trust_tier(&from_tainted_parent),
        LocalTrustTier::UnattendedExternal
    );
}
