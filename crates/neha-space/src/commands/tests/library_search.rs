//! `library_search` against the record's own Library rows.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, PageAccess};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_loop::tools::{LibraryKind, LibrarySearchCall, MemoryCall};
use serde_json::{Value, json};

use crate::home::Home;
use neha_bot::run::{HistoryScope, McpCatalog, answer, group_refusal_for_test};
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store};

/// An instant `seconds` after the Unix epoch.
fn at(seconds: i64) -> Timestamp {
    Timestamp::from_microseconds(seconds * 1_000_000).unwrap()
}

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

/// A Space where Ada owns Scout, Mallory shares a Group with it, and Sam owns
/// Rover, with every Library row either Bot left before the search.
struct LibrarySpace {
    _directory: tempfile::TempDir,
    projected: Arc<ProjectedStore>,
    state: neha_record::state::SharedState,
    owner: Id,
    member: Id,
    scout: Id,
    group: Id,
    board: Id,
    scout_chat: Id,
    doomed: Id,
    /// The Group Page every member may read.
    shared: Id,
    /// The newest Group Page.
    plan: Id,
    /// The Group Page Mallory owns.
    memo: Id,
    /// The Page in Ada's own Chat.
    chat_page: Id,
    /// The File Scout delivered to the Group.
    notes: Id,
    /// The Board Page every Board reader may read.
    board_shared: Id,
    /// The Board Page only Ada may read.
    board_private: Id,
    /// The Board Page shared with Mallory only.
    board_people: Id,
    /// The reference File Mallory uploaded to the Board.
    board_reference: Id,
    /// The File Scout delivered to the Board.
    board_delivered: Id,
}

async fn library_space() -> LibrarySpace {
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
    let stranger = Id::new();
    let scout = Id::new();
    let rover = Id::new();
    let scout_chat = Id::new();
    let rover_chat = Id::new();
    let group = Id::new();
    let board = Id::new();
    let doomed = Id::new();
    let owner_computer = Id::new();
    let stranger_computer = Id::new();
    let (shared, plan, memo, chat_page, notes) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    let (board_shared, board_private, board_people, board_reference, board_delivered) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    let sha256 = "a".repeat(64);
    let page_created = |page: Id, chat: Id, page_owner: Id, bot: Id, title: &str| {
        draft(
            EventKind::PageCreated,
            Author::Bot(bot),
            json!({
                "page": page,
                "owner": page_owner,
                "bot": bot,
                "source_chat": chat,
                "title": title,
            }),
        )
        .acting(page_owner)
    };
    let page_saved = |page: Id, page_owner: Id, bot: Id, version: u32| {
        draft(
            EventKind::PageSaved,
            Author::Bot(bot),
            json!({
                "page": page,
                "version": version,
                "sha256": sha256,
                "size": 12,
                "media_type": "text/html",
            }),
        )
        .acting(page_owner)
    };
    let file_added = |file: Id, chat: Id, name: &str, author: Author, acting: Option<Id>| {
        let draft = draft(
            EventKind::FileAdded,
            author,
            json!({
                "file": file,
                "chat": chat,
                "name": name,
                "media_type": "text/markdown",
                "size": 12,
                "sha256": sha256,
            }),
        );
        match acting {
            Some(acting) => draft.acting(acting),
            None => draft,
        }
    };
    let append = |label: &'static str, seconds: i64, drafts: Vec<EventDraft>| {
        let projected = projected.clone();
        async move {
            projected
                .append(
                    AppendRequest::new(Id::new(), label.to_owned(), drafts).with_at(at(seconds)),
                )
                .await
                .unwrap();
        }
    };

    append(
        "space",
        1_000,
        vec![
            draft(
                EventKind::UserJoined,
                Author::User(owner),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            draft(
                EventKind::UserJoined,
                Author::User(member),
                json!({"display_name": "Mallory", "is_admin": false}),
            ),
            draft(
                EventKind::UserJoined,
                Author::User(stranger),
                json!({"display_name": "Sam", "is_admin": false}),
            ),
            draft(
                EventKind::ComputerCreated,
                Author::User(owner),
                json!({
                    "computer": owner_computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            draft(
                EventKind::ComputerCreated,
                Author::User(stranger),
                json!({
                    "computer": stranger_computer,
                    "owner": stranger,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
            ),
            draft(
                EventKind::BotCreated,
                Author::User(owner),
                json!({
                    "bot": scout,
                    "owner": owner,
                    "name": "Scout",
                    "computer": owner_computer,
                    "chat": scout_chat,
                }),
            ),
            draft(
                EventKind::BotCreated,
                Author::User(stranger),
                json!({
                    "bot": rover,
                    "owner": stranger,
                    "name": "Rover",
                    "computer": stranger_computer,
                    "chat": rover_chat,
                }),
            ),
            draft(
                EventKind::ChatCreated,
                Author::User(owner),
                json!({"chat": scout_chat, "owner": owner, "bot": scout}),
            ),
            draft(
                EventKind::ChatCreated,
                Author::User(stranger),
                json!({"chat": rover_chat, "owner": stranger, "bot": rover}),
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
                    "member": {"kind": "bot", "id": scout},
                    "added_by": owner,
                }),
            ),
            draft(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": doomed, "owner": owner, "name": "Doomed"}),
            ),
            draft(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                json!({
                    "group": doomed,
                    "member": {"kind": "bot", "id": scout},
                    "added_by": owner,
                }),
            ),
        ],
    )
    .await;
    append(
        "chat-page",
        2_000,
        vec![
            page_created(chat_page, scout_chat, owner, scout, "Harbor Notes"),
            page_saved(chat_page, owner, scout, 1),
        ],
    )
    .await;
    append(
        "memo",
        3_000,
        vec![
            page_created(memo, group, member, scout, "Mallory Memo"),
            page_saved(memo, member, scout, 1),
        ],
    )
    .await;
    append(
        "shared",
        4_000,
        vec![
            page_created(shared, group, owner, scout, "Quarterly Report"),
            page_saved(shared, owner, scout, 1),
        ],
    )
    .await;
    append(
        "notes",
        5_000,
        vec![file_added(
            notes,
            group,
            "Notes.md",
            Author::Bot(scout),
            Some(owner),
        )],
    )
    .await;
    append(
        "plan",
        6_000,
        vec![
            page_created(plan, group, owner, scout, "Project Plan"),
            page_saved(plan, owner, scout, 1),
        ],
    )
    .await;
    append(
        "member-file",
        7_000,
        vec![file_added(
            Id::new(),
            group,
            "member.txt",
            Author::User(member),
            None,
        )],
    )
    .await;
    let (doomed_page, doomed_file) = (Id::new(), Id::new());
    append(
        "doomed",
        8_000,
        vec![
            page_created(doomed_page, doomed, owner, scout, "Lost Notes"),
            page_saved(doomed_page, owner, scout, 1),
            file_added(
                doomed_file,
                doomed,
                "lost.csv",
                Author::Bot(scout),
                Some(owner),
            ),
        ],
    )
    .await;
    let (rover_page, rover_file) = (Id::new(), Id::new());
    append(
        "rover",
        9_000,
        vec![
            page_created(rover_page, rover_chat, stranger, rover, "Rover Draft"),
            page_saved(rover_page, stranger, rover, 1),
            file_added(
                rover_file,
                rover_chat,
                "rover.txt",
                Author::Bot(rover),
                Some(stranger),
            ),
        ],
    )
    .await;
    append(
        "doomed-deleted",
        10_000,
        vec![draft(
            EventKind::GroupDeleted,
            Author::User(owner),
            json!({"group": doomed, "deleted_by": owner, "members": [owner], "was_public": false}),
        )],
    )
    .await;
    append(
        "board",
        11_000,
        vec![
            draft(
                EventKind::BoardCreated,
                Author::User(owner),
                json!({
                    "board": board,
                    "owner": owner,
                    "name": "Launch Board",
                    "standalone": true,
                    "claimants": [scout],
                    "tags": [],
                }),
            ),
            draft(
                EventKind::BoardGrantSet,
                Author::User(owner),
                json!({
                    "board": board,
                    "principal": {"kind": "bot", "id": scout},
                    "role": "post",
                }),
            ),
            draft(
                EventKind::BoardGrantSet,
                Author::User(owner),
                json!({
                    "board": board,
                    "principal": {"kind": "user", "id": member},
                    "role": "post",
                }),
            ),
        ],
    )
    .await;
    append(
        "board-shared",
        12_000,
        vec![
            page_created(board_shared, board, owner, scout, "Board Plan"),
            page_saved(board_shared, owner, scout, 1),
        ],
    )
    .await;
    append(
        "board-delivered",
        12_500,
        vec![file_added(
            board_delivered,
            board,
            "Delivered.csv",
            Author::Bot(scout),
            Some(owner),
        )],
    )
    .await;
    append(
        "board-reference",
        13_000,
        vec![file_added(
            board_reference,
            board,
            "Reference.txt",
            Author::User(member),
            None,
        )],
    )
    .await;
    append(
        "board-private",
        14_000,
        vec![
            page_created(board_private, board, owner, scout, "Board Secret"),
            page_saved(board_private, owner, scout, 1),
            draft(
                EventKind::PageAccessChanged,
                Author::User(owner),
                json!({
                    "page": board_private,
                    "previous": PageAccess::Board,
                    "access": PageAccess::OwnerOnly,
                }),
            ),
        ],
    )
    .await;
    append(
        "board-people",
        15_000,
        vec![
            page_created(board_people, board, owner, scout, "Board People"),
            page_saved(board_people, owner, scout, 1),
            draft(
                EventKind::PageAccessChanged,
                Author::User(owner),
                json!({
                    "page": board_people,
                    "previous": PageAccess::Board,
                    "access": PageAccess::People { users: vec![member] },
                }),
            ),
        ],
    )
    .await;

    let state = projected.shared_state();
    LibrarySpace {
        _directory: directory,
        projected,
        state,
        owner,
        member,
        scout,
        group,
        board,
        scout_chat,
        doomed,
        shared,
        plan,
        memo,
        chat_page,
        notes,
        board_shared,
        board_private,
        board_people,
        board_reference,
        board_delivered,
    }
}

/// The scope of a Scout Run working in the Group for Mallory or in Ada's
/// Chat for Ada.
fn scope(space: &LibrarySpace, member: bool) -> HistoryScope {
    HistoryScope {
        run: Id::new(),
        chat: if member {
            space.group
        } else {
            space.scout_chat
        },
        bot: space.scout,
        acting: if member { space.member } else { space.owner },
        group: member,
        cutoff: Seq::from_i64(100).unwrap(),
    }
}

/// One `library_search` call.
fn search(query: &str, kind: LibraryKind, limit: usize) -> MemoryCall {
    MemoryCall::LibrarySearch(LibrarySearchCall {
        group: None,
        query: query.to_owned(),
        kind,
        limit,
    })
}

/// Answers one call and returns the JSON rows it names.
async fn rows(space: &LibrarySpace, scope: &HistoryScope, request: &MemoryCall) -> Vec<Value> {
    let mcp = McpCatalog::build(Vec::new());
    let (answer, _) = answer(
        space.projected.backend(),
        &space.state,
        scope,
        &mcp,
        request,
    )
    .await
    .unwrap();
    assert!(
        answer.starts_with('['),
        "a library answer is a JSON array: {answer}"
    );
    serde_json::from_str::<Vec<Value>>(&answer).unwrap()
}

async fn ids(space: &LibrarySpace, scope: &HistoryScope, request: &MemoryCall) -> Vec<Id> {
    rows(space, scope, request)
        .await
        .into_iter()
        .map(|row| row["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

#[tokio::test]
async fn library_search_reads_the_bots_library_under_the_acting_users_boundary() {
    let space = library_space().await;
    let everything = search("", LibraryKind::All, 20);

    // Mallory reads the shared Group: its Group Pages and Scout's File there,
    // newest first. Ada's Chat, the shared Board, the deleted Group, another
    // Bot, and a member's own Group File never appear.
    let member_rows = rows(&space, &scope(&space, true), &everything).await;
    let member_ids: Vec<Id> = member_rows
        .iter()
        .map(|row| row["id"].as_str().unwrap().parse().unwrap())
        .collect();
    assert_eq!(
        member_ids,
        vec![space.plan, space.notes, space.shared, space.memo]
    );
    let notes = member_rows
        .iter()
        .find(|row| row["id"] == json!(space.notes))
        .unwrap();
    assert_eq!(notes["kind"], "file");
    assert_eq!(notes["title"], "Notes.md");
    assert_eq!(notes["chat_id"], json!(space.group));
    assert!(notes.get("version").is_none(), "{notes}");
    let shared = member_rows
        .iter()
        .find(|row| row["id"] == json!(space.shared))
        .unwrap();
    assert_eq!(shared["kind"], "page");
    assert_eq!(shared["version"], 1);
    assert_eq!(shared["media_type"], "text/html");

    // Ada's private Chat reads only its own Page; the shared Group's and
    // shared Board's items stay out of its answer.
    let owner_rows = rows(&space, &scope(&space, false), &everything).await;
    let owner_ids: Vec<Id> = owner_rows
        .iter()
        .map(|row| row["id"].as_str().unwrap().parse().unwrap())
        .collect();
    assert_eq!(owner_ids, vec![space.chat_page]);

    // A shared Board shows both members its container-wide Pages and every
    // File in its scope, including a reference File Mallory uploaded. Its
    // narrowed OwnerOnly/People Pages stay hidden.
    let board_scope = |acting: Id| HistoryScope {
        run: Id::new(),
        chat: space.board,
        bot: space.scout,
        acting,
        group: true,
        cutoff: Seq::from_i64(100).unwrap(),
    };
    for acting in [space.owner, space.member] {
        let board = board_scope(acting);
        let board_rows = rows(&space, &board, &everything).await;
        let board_ids: Vec<Id> = board_rows
            .iter()
            .map(|row| row["id"].as_str().unwrap().parse().unwrap())
            .collect();
        assert_eq!(
            board_ids,
            vec![
                space.board_reference,
                space.board_delivered,
                space.board_shared
            ],
            "a shared Board hides narrowed Pages and includes reference Files"
        );
        assert!(
            !board_ids.contains(&space.board_private) && !board_ids.contains(&space.board_people),
            "narrowed Board Pages stay hidden from both members: {board_rows:?}"
        );
        assert!(
            board_rows
                .iter()
                .all(|row| row["title"] != "Board Secret" && row["title"] != "Board People"),
            "a narrowed Board Page never enters the shared answer: {board_rows:?}"
        );
        let reference = board_rows
            .iter()
            .find(|row| row["id"] == json!(space.board_reference))
            .unwrap();
        assert_eq!(reference["kind"], "file");
        assert_eq!(reference["title"], "Reference.txt");
        assert_eq!(reference["chat_id"], json!(space.board));
    }
    // A narrowed Board Page's title matches nothing in the Board scope, and a
    // Board search returns nothing from other Conversations.
    for query in ["secret", "people", "harbor", "notes"] {
        assert!(
            rows(
                &space,
                &board_scope(space.owner),
                &search(query, LibraryKind::All, 10)
            )
            .await
            .is_empty(),
            "{query} must not cross the Board boundary"
        );
    }
    // A Group search never returns Board reference Files.
    assert!(
        rows(
            &space,
            &scope(&space, true),
            &search("reference", LibraryKind::All, 10)
        )
        .await
        .is_empty()
    );
}

#[tokio::test]
async fn library_search_filters_by_query_kind_and_limit_and_fails_closed() {
    let space = library_space().await;
    let member = scope(&space, true);

    assert_eq!(
        ids(
            &space,
            &member,
            &search("QUARTERLY report", LibraryKind::All, 10)
        )
        .await,
        vec![space.shared],
        "the folded query matches a Page title across case"
    );
    assert_eq!(
        ids(&space, &member, &search("notes", LibraryKind::All, 10)).await,
        vec![space.notes],
        "a hidden title in a deleted Group never matches"
    );
    assert_eq!(
        ids(&space, &member, &search("", LibraryKind::File, 10)).await,
        vec![space.notes]
    );
    assert_eq!(
        ids(&space, &member, &search("plan", LibraryKind::Page, 1)).await,
        vec![space.plan],
        "the limit keeps the newest match"
    );

    // A Run whose own Group is gone answers the closed refusal, as every
    // history tool does, before it reads any row: the deleted Group's Page
    // and File stay unreachable even though Scout authored both.
    let mcp = McpCatalog::build(Vec::new());
    let mut closed = scope(&space, true);
    closed.chat = space.doomed;
    let answer = answer(
        space.projected.backend(),
        &space.state,
        &closed,
        &mcp,
        &search("lost", LibraryKind::All, 10),
    )
    .await
    .unwrap();
    assert_eq!(answer.0, group_refusal_for_test());
}
