//! Search across the record: the read laws, the kinds it groups, and the
//! place each result opens at.
//!
//! The tests call the command layer the socket calls, on a real Space whose
//! record they seed, so an answer proves the command a client sends.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::role::Role;
use neha::surface::{CommandCall, Search, SearchKind, SearchResults};
use neha::time::Timestamp;
use neha_space::commands;
use neha_space::identity::{Account, Session};
use neha_space::server::ApiError;
use neha_space::store::{AppendRequest, ProjectedStore, Store};
use neha_space::{Home, Running, start};
use serde_json::json;

/// A Space whose record holds two Users, each with a Bot, a Chat, a Message
/// and a File that carry the same word.
struct Seeded {
    running: Running,
    ada: Account,
    eve: Account,
    scout: Id,
    scout_chat: Id,
    /// Ada's private Group, whose Canvas carries the word "harbor".
    group: Id,
    // Dropped after the Space: it holds the directories the Space uses.
    directory: tempfile::TempDir,
}

async fn seeded() -> Seeded {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let running = start(home, 0).await.unwrap();
    let fields = running.test_fields();
    let ada = Id::new();
    let eve = Id::new();
    let pool = neha_space::test_support::identity::pool(fields.identity);
    for (id, name, role, is_admin) in [(ada, "Ada", "owner", 1), (eve, "Eve", "member", 0)] {
        sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
             VALUES (?, ?, '', ?, 0, ?)",
        )
        .bind(id.to_string())
        .bind(name)
        .bind(is_admin)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO account_identities (account_id, issuer, subject, created_at) \
             VALUES (?, 'neha-host', ?, 0)",
        )
        .bind(id.to_string())
        .bind(format!("test:{id}"))
        .execute(pool)
        .await
        .unwrap();
    }
    let computer = Id::new();
    let scout = Id::new();
    let scout_chat = Id::new();
    let eve_bot = Id::new();
    let eve_chat = Id::new();
    let scout_message = Id::new();
    let eve_message = Id::new();
    let report = Id::new();
    let carrier = Id::new();
    let group = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(ada),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(eve),
            json!({"display_name": "Eve", "is_admin": false}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(ada),
            json!({
                "computer": computer,
                "owner": ada,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(ada),
            json!({
                "bot": scout,
                "owner": ada,
                "name": "Budget Scout",
                "computer": computer,
                "chat": scout_chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(ada),
            json!({"chat": scout_chat, "owner": ada, "bot": scout}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(eve),
            json!({
                "bot": eve_bot,
                "owner": eve,
                "name": "Budgeteer",
                "computer": computer,
                "chat": eve_chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(eve),
            json!({"chat": eve_chat, "owner": eve, "bot": eve_bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ada),
            json!({
                "message": scout_message,
                "chat": scout_chat,
                "text": "the budget is approved",
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(eve),
            json!({
                "message": eve_message,
                "chat": eve_chat,
                "text": "the budget of another User",
            }),
        ),
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(ada),
            json!({
                "file": report,
                "chat": scout_chat,
                "name": "budget.xlsx",
                "media_type": "application/vnd.ms-excel",
                "size": 4,
                "sha256": "a".repeat(64),
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(ada),
            json!({
                "message": carrier,
                "chat": scout_chat,
                "text": "the budget sheet is attached",
                "file": report,
            }),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(ada),
            json!({"group": group, "owner": ada, "name": "Operations"}),
        ),
        EventDraft::new(
            EventKind::GroupCanvasSaved,
            Author::User(ada),
            json!({
                "group": group,
                "revision": 1,
                "content": "The harbor release review is on Friday.",
            }),
        ),
    ];
    running
        .append_for_test(AppendRequest::new(Id::new(), "search-seed", drafts))
        .await
        .unwrap();

    Seeded {
        directory,
        running,
        ada: account(ada, "Ada", Role::Owner),
        eve: account(eve, "Eve", Role::Member),
        scout,
        scout_chat,
        group,
    }
}

fn account(id: Id, display_name: &str, role: Role) -> Account {
    Account {
        id,
        display_name: display_name.to_owned(),
        is_admin: role.administers(),
        role,
    }
}

/// The session a command runs as, which a read neither names nor changes.
fn session() -> Session {
    Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: "test".to_owned(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
    }
}

async fn search(
    seeded: &Seeded,
    caller: &Account,
    arguments: Search,
) -> Result<SearchResults, ApiError> {
    let context = seeded.running.command_context();
    let outcome = commands::execute(
        &context,
        caller,
        &session(),
        Id::new(),
        CommandCall::Search(arguments),
    )
    .await?;

    Ok(serde_json::from_value(outcome.result).unwrap())
}

fn query() -> Search {
    Search {
        query: "budget".to_owned(),
        chat: None,
        bot: None,
        file: false,
        since: None,
        until: None,
        older: false,
    }
}

fn group(answer: &SearchResults, kind: SearchKind) -> Option<&neha::surface::SearchGroup> {
    answer.groups.iter().find(|group| group.kind == kind)
}

fn titles(answer: &SearchResults, kind: SearchKind) -> Vec<String> {
    group(answer, kind)
        .map(|group| {
            group
                .results
                .iter()
                .map(|result| {
                    result
                        .snippet
                        .clone()
                        .or_else(|| result.title.clone())
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_names_each_kind_it_matched() {
    let seeded = seeded().await;

    let answer = search(&seeded, &seeded.ada, query()).await.unwrap();

    assert_eq!(
        answer
            .groups
            .iter()
            .map(|group| group.kind)
            .collect::<Vec<_>>(),
        [SearchKind::Message, SearchKind::File, SearchKind::Bot],
        "the answer groups Messages, Files, and Bots"
    );
    assert_eq!(
        titles(&answer, SearchKind::Message),
        ["the budget sheet is attached", "the budget is approved"],
        "the newest Message comes first"
    );
    let files = &group(&answer, SearchKind::File).unwrap().results[0];
    assert_eq!(files.title.as_deref(), Some("budget.xlsx"));
    assert_eq!(files.place, Some(seeded.scout_chat));
    assert!(
        files.message.is_some(),
        "a File result names the Message that carries it"
    );
    let bots = &group(&answer, SearchKind::Bot).unwrap().results[0];
    assert_eq!(bots.id, seeded.scout);
    assert_eq!(bots.place, Some(seeded.scout_chat));
    assert!(
        bots.at.is_some(),
        "a Bot result names when the record created it"
    );

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_never_reads_another_users_record() {
    let seeded = seeded().await;

    // Eve's own answer holds her Chat's Message and her Bot, and Ada's record
    // answers neither.
    let eve = search(&seeded, &seeded.eve, query()).await.unwrap();
    assert_eq!(
        titles(&eve, SearchKind::Message),
        ["the budget of another User"]
    );
    assert_eq!(titles(&eve, SearchKind::Bot), ["Budgeteer"]);

    let ada = search(&seeded, &seeded.ada, query()).await.unwrap();
    assert_eq!(
        titles(&ada, SearchKind::Message),
        ["the budget sheet is attached", "the budget is approved"],
        "another User's Message is never returned"
    );
    assert_eq!(titles(&ada, SearchKind::Bot), ["Budget Scout"]);
    assert!(
        group(&ada, SearchKind::File).is_some(),
        "Ada reads the File her Chat holds"
    );

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_narrows_widens_and_refuses() {
    let seeded = seeded().await;

    let scoped = Search {
        chat: Some(seeded.scout_chat),
        ..query()
    };
    let answer = search(&seeded, &seeded.ada, scoped).await.unwrap();
    assert_eq!(
        titles(&answer, SearchKind::Message),
        ["the budget sheet is attached", "the budget is approved"]
    );

    let bot_scope = Search {
        bot: Some(seeded.scout),
        ..query()
    };
    let answer = search(&seeded, &seeded.ada, bot_scope).await.unwrap();
    assert_eq!(titles(&answer, SearchKind::Bot), ["Budget Scout"]);

    let narrowed = Search {
        file: true,
        ..query()
    };
    let answer = search(&seeded, &seeded.ada, narrowed).await.unwrap();
    assert_eq!(
        titles(&answer, SearchKind::Message),
        ["the budget sheet is attached"],
        "Messages with a File narrow the answer"
    );

    // A range before the seeded Messages holds nothing.
    let early = Search {
        until: Some(Timestamp::UNIX_EPOCH),
        ..query()
    };
    let answer = search(&seeded, &seeded.ada, early).await.unwrap();
    assert!(answer.groups.is_empty(), "a time range narrows the answer");

    let unknown_bot = Search {
        bot: Some(Id::new()),
        ..query()
    };
    let answer = search(&seeded, &seeded.ada, unknown_bot).await.unwrap();
    assert!(
        answer.groups.is_empty(),
        "a Bot the caller may not use matches nothing"
    );

    let empty = Search {
        query: "  ".to_owned(),
        ..query()
    };
    let refused = search(&seeded, &seeded.ada, empty).await;
    assert!(refused.is_err(), "a search needs words to look for");

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_matches_a_readable_groups_canvas() {
    let seeded = seeded().await;
    let canvas_query = Search {
        query: "harbor".to_owned(),
        ..query()
    };

    // A member reads the words in the live document, newest first.
    let answer = search(&seeded, &seeded.ada, canvas_query.clone())
        .await
        .unwrap();
    let found = group(&answer, SearchKind::Canvas).expect("Ada's Group Canvas matches");
    assert_eq!(found.results.len(), 1);
    let row = &found.results[0];
    assert_eq!((row.id, row.place), (seeded.group, Some(seeded.group)));
    assert_eq!(row.title.as_deref(), Some("Operations"));
    assert!(
        row.snippet.as_deref().unwrap().contains("harbor"),
        "{row:?}"
    );
    assert_eq!(row.author, Some(Author::User(seeded.ada.id)));
    assert!(row.at.is_some());
    assert!(row.message.is_none());

    // Narrowing to the Group keeps its Canvas; narrowing elsewhere or to
    // Files alone names no Canvas.
    let scoped = Search {
        chat: Some(seeded.group),
        ..canvas_query.clone()
    };
    assert!(
        group(
            &search(&seeded, &seeded.ada, scoped).await.unwrap(),
            SearchKind::Canvas
        )
        .is_some()
    );
    let elsewhere = Search {
        chat: Some(seeded.scout_chat),
        ..canvas_query.clone()
    };
    assert!(
        group(
            &search(&seeded, &seeded.ada, elsewhere).await.unwrap(),
            SearchKind::Canvas
        )
        .is_none()
    );
    let files = Search {
        file: true,
        ..canvas_query.clone()
    };
    assert!(
        group(
            &search(&seeded, &seeded.ada, files).await.unwrap(),
            SearchKind::Canvas
        )
        .is_none(),
        "a File-only search names no Canvas"
    );

    // A non-member reads nothing.
    assert!(
        group(
            &search(&seeded, &seeded.eve, canvas_query.clone())
                .await
                .unwrap(),
            SearchKind::Canvas
        )
        .is_none(),
        "another User's Group Canvas is never returned"
    );

    // A deleted Group takes its Canvas out of the search with it.
    seeded
        .running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "search-canvas-delete",
            vec![EventDraft::new(
                EventKind::GroupDeleted,
                Author::User(seeded.ada.id),
                json!({
                    "group": seeded.group,
                    "deleted_by": seeded.ada.id,
                    "members": [seeded.ada.id],
                }),
            )],
        ))
        .await
        .unwrap();
    assert!(
        group(
            &search(&seeded, &seeded.ada, canvas_query).await.unwrap(),
            SearchKind::Canvas
        )
        .is_none(),
        "a deleted Group's Canvas is not searchable"
    );

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_nul_message_survives_restart_and_rebuild() {
    use std::sync::Arc;

    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{Connection as _, SqliteConnection};

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let user = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({
                "computer": computer,
                "owner": user,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "sharing": "shared",
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({
                "bot": bot,
                "owner": user,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "before\0after"}),
        ),
    ];
    let record = Arc::new(Store::open(&home).await.unwrap());
    record
        .append(AppendRequest::new(Id::new(), "old-nul", drafts))
        .await
        .unwrap();
    let projected = ProjectedStore::open(record.clone()).await.unwrap();
    assert_eq!(
        projected
            .reader()
            .messages_after(chat, None, neha::seq::Seq::ZERO, None)
            .await
            .unwrap()
            .into_iter()
            .find(|view| view.id == message)
            .unwrap()
            .text,
        "before\0after"
    );
    drop(projected);
    Arc::try_unwrap(record)
        .ok()
        .expect("the projected Store released its record")
        .close()
        .await
        .unwrap();

    let mut connection = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(home.db_path())
            .create_if_missing(false),
    )
    .await
    .unwrap();
    sqlx::query(
        "DELETE FROM meta WHERE key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
    )
    .execute(&mut connection)
    .await
    .unwrap();
    drop(connection);

    let record = Arc::new(Store::open(&home).await.unwrap());
    let rebuilt = ProjectedStore::open(record.clone()).await.unwrap();
    let messages = rebuilt
        .reader()
        .messages_after(chat, None, neha::seq::Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .find(|view| view.id == message)
            .unwrap()
            .text,
        "before\0after"
    );
    drop(rebuilt);
    Arc::try_unwrap(record)
        .ok()
        .expect("the rebuilt Store released its record")
        .close()
        .await
        .unwrap();
}
