//! Search across the record: the read laws, the kinds it groups, and the
//! place each result opens at.
//!
//! The tests call the command layer the socket calls, on a real Space whose
//! record they seed, so an answer proves the command a client sends.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, PageAccess};
use neha::role::Role;
use neha::surface::{CommandCall, Search, SearchKind, SearchResults};
use neha::time::Timestamp;
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store};
use neha_space::commands;
use neha_space::identity::{Account, Session};
use neha_space::server::ApiError;
use neha_space::{Home, Running, start};
use serde_json::json;

/// A Space whose record holds two Users, each with a Bot, a Chat, a Message
/// and a File that carry the same word, and a Pages word spread over a
/// private Page, a Space-shared Page, a Group Page, and Eve's private Page.
struct Seeded {
    running: Running,
    ada: Account,
    eve: Account,
    scout: Id,
    scout_chat: Id,
    eve_bot: Id,
    /// Eve's Chat with her Bot.
    eve_chat: Id,
    /// Ada's private Group, whose Canvas carries the word "harbor".
    group: Id,
    // Dropped after the Space: it holds the directories the Space uses.
    directory: tempfile::TempDir,
    /// Ada's private Page in her Chat with Scout.
    ada_page: Id,
    /// Ada's Page in the same Chat, shared with every member of the Space.
    shared_page: Id,
    /// Eve's private Page in her own Chat.
    eve_page: Id,
    /// The Page Ada's Bot authored in her Group.
    group_page: Id,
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
    let ada_page = Id::new();
    let shared_page = Id::new();
    let eve_page = Id::new();
    let group_page = Id::new();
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
        page_created(ada_page, ada, scout, scout_chat, "Budget Portfolio"),
        page_saved(ada_page, scout, ada),
        page_created(shared_page, ada, scout, scout_chat, "Portfolio Space Draft"),
        page_saved(shared_page, scout, ada),
        EventDraft::new(
            EventKind::PageAccessChanged,
            Author::User(ada),
            json!({
                "page": shared_page,
                "previous": PageAccess::OwnerOnly,
                "access": PageAccess::Space,
            }),
        ),
        page_created(eve_page, eve, eve_bot, eve_chat, "Eve Portfolio Notes"),
        page_saved(eve_page, eve_bot, eve),
        page_created(group_page, ada, scout, group, "Portfolio Group Plan"),
        page_saved(group_page, scout, ada),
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
        eve_bot,
        eve_chat,
        group,
        ada_page,
        shared_page,
        eve_page,
        group_page,
    }
}

/// A Bot's Page in the Chat it shares with the Page's owner.
fn page_created(page: Id, owner: Id, bot: Id, chat: Id, title: &str) -> EventDraft {
    EventDraft::new(
        EventKind::PageCreated,
        Author::Bot(bot),
        json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": title,
        }),
    )
    .acting(owner)
}

/// The first saved version of a Bot's Page.
fn page_saved(page: Id, bot: Id, owner: Id) -> EventDraft {
    EventDraft::new(
        EventKind::PageSaved,
        Author::Bot(bot),
        json!({
            "page": page,
            "version": 1,
            "media_type": "text/html",
            "size": 5,
            "sha256": "a".repeat(64),
        }),
    )
    .acting(owner)
}

/// Appends events the record holds at `at`, which the wall clock may never
/// reach during a test.
async fn append_at(seeded: &Seeded, fingerprint: &str, at: Timestamp, drafts: Vec<EventDraft>) {
    seeded
        .running
        .append_for_test(AppendRequest {
            at: Some(at),
            ..AppendRequest::new(Id::new(), fingerprint, drafts)
        })
        .await
        .unwrap();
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
        channel_kind: None,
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
        before: None,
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
        [
            SearchKind::Message,
            SearchKind::File,
            SearchKind::Page,
            SearchKind::Bot
        ],
        "the answer groups Messages, Files, Pages, and Bots"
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
    let pages = &group(&answer, SearchKind::Page).unwrap().results[0];
    assert_eq!(pages.id, seeded.ada_page);
    assert_eq!(pages.title.as_deref(), Some("Budget Portfolio"));
    assert_eq!(pages.place, Some(seeded.scout_chat));
    assert_eq!(pages.author, Some(Author::Bot(seeded.scout)));
    assert!(
        pages.at.is_some() && pages.message.is_none() && pages.snippet.is_none(),
        "a Page result names its title, its place, its Bot, and its update"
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
    assert!(
        group(&eve, SearchKind::Page).is_none(),
        "another User's private Page is never returned"
    );

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_finds_pages_by_title_for_readers_only() {
    let seeded = seeded().await;
    let portfolio = Search {
        query: "PORTFOLIO".to_owned(),
        ..query()
    };

    // The owner finds every Page they read by its title, whatever case the
    // words were typed in, and the answer groups Pages by themselves.
    let ada = search(&seeded, &seeded.ada, portfolio.clone())
        .await
        .unwrap();
    assert_eq!(
        ada.groups
            .iter()
            .map(|group| group.kind)
            .collect::<Vec<_>>(),
        [SearchKind::Page]
    );
    let mut found = titles(&ada, SearchKind::Page);
    found.sort();
    assert_eq!(
        found,
        [
            "Budget Portfolio",
            "Portfolio Group Plan",
            "Portfolio Space Draft"
        ]
    );
    assert!(!group(&ada, SearchKind::Page).unwrap().more);

    // A Space-shared Page is read without its source Chat: Eve finds it and
    // her own Page, but neither Ada's private Page nor the Group's.
    let eve = search(&seeded, &seeded.eve, portfolio.clone())
        .await
        .unwrap();
    let mut found = titles(&eve, SearchKind::Page);
    found.sort();
    assert_eq!(found, ["Eve Portfolio Notes", "Portfolio Space Draft"]);
    assert!(
        group(&eve, SearchKind::Page)
            .unwrap()
            .results
            .iter()
            .any(|row| row.id == seeded.eve_page
                && row.author == Some(Author::Bot(seeded.eve_bot))),
        "a Page result names the Bot that authored it"
    );

    // The newest Page comes first, and a time range narrows by the last
    // update: a rename dated in the next century moves Ada's Page there,
    // past every Page the seed wrote on the wall clock.
    let before = Timestamp::from_microseconds(4_102_444_799_000_000).unwrap();
    let later = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
    append_at(
        &seeded,
        "search-page-rename",
        later,
        vec![EventDraft::new(
            EventKind::PageRenamed,
            Author::User(seeded.ada.id),
            json!({"page": seeded.ada_page, "title": "Renamed Portfolio"}),
        )],
    )
    .await;
    let ada = search(&seeded, &seeded.ada, portfolio.clone())
        .await
        .unwrap();
    assert_eq!(
        titles(&ada, SearchKind::Page)[0],
        "Renamed Portfolio",
        "the newest Page comes first"
    );
    let since = Search {
        since: Some(later),
        ..portfolio.clone()
    };
    assert_eq!(
        titles(
            &search(&seeded, &seeded.ada, since).await.unwrap(),
            SearchKind::Page
        ),
        ["Renamed Portfolio"]
    );
    let until = Search {
        until: Some(before),
        ..portfolio.clone()
    };
    let mut found = titles(
        &search(&seeded, &seeded.ada, until).await.unwrap(),
        SearchKind::Page,
    );
    found.sort();
    assert_eq!(found, ["Portfolio Group Plan", "Portfolio Space Draft"]);

    // A revoked share leaves the Page in its owner's answer alone.
    seeded
        .running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "search-page-revoke",
            vec![EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(seeded.ada.id),
                json!({
                    "page": seeded.shared_page,
                    "previous": PageAccess::Space,
                    "access": PageAccess::OwnerOnly,
                }),
            )],
        ))
        .await
        .unwrap();
    let eve = search(&seeded, &seeded.eve, portfolio.clone())
        .await
        .unwrap();
    assert_eq!(titles(&eve, SearchKind::Page), ["Eve Portfolio Notes"]);

    // A deleted Page leaves the search with its record.
    seeded
        .running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "search-page-delete",
            vec![EventDraft::new(
                EventKind::PageDeleted,
                Author::User(seeded.ada.id),
                json!({"page": seeded.ada_page, "access": PageAccess::OwnerOnly}),
            )],
        ))
        .await
        .unwrap();
    let ada = search(&seeded, &seeded.ada, portfolio).await.unwrap();
    let mut found = titles(&ada, SearchKind::Page);
    found.sort();
    assert_eq!(
        found,
        ["Portfolio Group Plan", "Portfolio Space Draft"],
        "a deleted Page is not searchable"
    );

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_narrows_pages_by_chat_bot_and_file() {
    let seeded = seeded().await;
    let portfolio = Search {
        query: "portfolio".to_owned(),
        ..query()
    };

    // A Chat scope keeps the Pages that came from that Conversation.
    let in_group = Search {
        chat: Some(seeded.group),
        ..portfolio.clone()
    };
    assert_eq!(
        titles(
            &search(&seeded, &seeded.ada, in_group).await.unwrap(),
            SearchKind::Page
        ),
        ["Portfolio Group Plan"]
    );
    let in_chat = Search {
        chat: Some(seeded.scout_chat),
        ..portfolio.clone()
    };
    let mut found = titles(
        &search(&seeded, &seeded.ada, in_chat).await.unwrap(),
        SearchKind::Page,
    );
    found.sort();
    assert_eq!(found, ["Budget Portfolio", "Portfolio Space Draft"]);

    // A Bot narrowing keeps the Pages that Bot authored, and a Bot the
    // caller may not use matches nothing at all.
    let eve_bot = Search {
        bot: Some(seeded.eve_bot),
        ..portfolio.clone()
    };
    assert_eq!(
        titles(
            &search(&seeded, &seeded.eve, eve_bot).await.unwrap(),
            SearchKind::Page
        ),
        ["Eve Portfolio Notes"]
    );
    let unknown_bot = Search {
        bot: Some(Id::new()),
        ..portfolio.clone()
    };
    assert!(
        search(&seeded, &seeded.eve, unknown_bot)
            .await
            .unwrap()
            .groups
            .is_empty()
    );

    // A File narrowing holds Messages and Files alone.
    let files = Search {
        file: true,
        ..portfolio
    };
    assert!(
        group(
            &search(&seeded, &seeded.ada, files).await.unwrap(),
            SearchKind::Page
        )
        .is_none(),
        "a File-only search names no Page"
    );

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_pages_the_newest_pages_and_reports_more() {
    let seeded = seeded().await;
    // Twenty-one newer Pages push Ada's matches past the newest page of 20.
    let drafts = (0..21)
        .flat_map(|n| {
            let page = Id::new();
            [
                page_created(
                    page,
                    seeded.ada.id,
                    seeded.scout,
                    seeded.scout_chat,
                    &format!("Portfolio {n}"),
                ),
                page_saved(page, seeded.scout, seeded.ada.id),
            ]
        })
        .collect();
    seeded
        .running
        .append_for_test(AppendRequest::new(Id::new(), "search-page-more", drafts))
        .await
        .unwrap();
    let portfolio = Search {
        query: "portfolio".to_owned(),
        ..query()
    };

    let answer = search(&seeded, &seeded.ada, portfolio.clone())
        .await
        .unwrap();
    let pages = group(&answer, SearchKind::Page).unwrap();
    assert_eq!(pages.results.len(), 20);
    assert!(pages.more, "a twenty-first match waits behind the page");
    let at = pages.results[0].at;
    assert!(
        pages.results.iter().all(|row| row.at == at),
        "the newest page holds only the newest batch"
    );

    let widened = Search {
        older: true,
        before: None,
        ..portfolio
    };
    let answer = search(&seeded, &seeded.ada, widened).await.unwrap();
    let pages = group(&answer, SearchKind::Page).unwrap();
    assert_eq!(pages.results.len(), 24, "every readable Page matches");
    assert!(!pages.more, "no match waits behind the widened page");
    let mut ats: Vec<_> = pages.results.iter().map(|row| row.at).collect();
    let sorted = ats.clone();
    ats.sort_by(|left, right| right.cmp(left));
    assert_eq!(ats, sorted, "the newest Page comes first");
    let mut older: Vec<_> = pages.results[21..].iter().map(|row| row.id).collect();
    older.sort();
    let mut seeded_ids = vec![seeded.ada_page, seeded.shared_page, seeded.group_page];
    seeded_ids.sort();
    assert_eq!(older, seeded_ids, "the seeded Pages follow the newer batch");

    seeded.running.shutdown().await;
    drop(seeded.directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn page_search_reads_past_unreadable_matches_and_bounds_the_library() {
    let seeded = seeded().await;
    let t_old = Timestamp::from_microseconds(1_000_000_000).unwrap();
    let t_mid = Timestamp::from_microseconds(1_500_000_000).unwrap();
    let t_new = Timestamp::from_microseconds(3_000_000_000).unwrap();

    // More unreadable matches than the old 2,000-row candidate cap, all newer
    // than the Pages Ada may read.
    let hidden: Vec<EventDraft> = (0..2_001)
        .map(|n| {
            page_created(
                Id::new(),
                seeded.eve.id,
                seeded.eve_bot,
                seeded.eve_chat,
                &format!("Starvation hidden {n}"),
            )
        })
        .collect();
    append_at(&seeded, "search-starvation-hidden", t_new, hidden).await;
    let files: Vec<EventDraft> = (0..201)
        .map(|n| {
            EventDraft::new(
                EventKind::FileAdded,
                Author::Bot(seeded.eve_bot),
                json!({
                    "file": Id::new(),
                    "chat": seeded.eve_chat,
                    "name": format!("library-cap-{n}"),
                    "media_type": "text/plain",
                    "size": 4,
                    "sha256": "a".repeat(64),
                }),
            )
            .acting(seeded.eve.id)
        })
        .collect();
    append_at(&seeded, "search-starvation-files", t_new, files).await;

    let mid = Id::new();
    let mut old_pages: Vec<Id> = (0..21).map(|_| Id::new()).collect();
    old_pages.sort_unstable();
    let old: Vec<EventDraft> = old_pages
        .iter()
        .enumerate()
        .map(|(n, page)| {
            page_created(
                *page,
                seeded.ada.id,
                seeded.scout,
                seeded.scout_chat,
                &format!("Starvation visible {n}"),
            )
        })
        .collect();
    append_at(&seeded, "search-starvation-old", t_old, old).await;
    append_at(
        &seeded,
        "search-starvation-mid",
        t_mid,
        vec![page_created(
            mid,
            seeded.ada.id,
            seeded.scout,
            seeded.scout_chat,
            "Starvation visible mid",
        )],
    )
    .await;

    let starvation = Search {
        query: "starvation".to_owned(),
        ..query()
    };
    let answer = search(&seeded, &seeded.ada, starvation.clone())
        .await
        .unwrap();
    let pages = group(&answer, SearchKind::Page)
        .expect("readable Pages behind unreadable matches are still found");
    assert_eq!(pages.results.len(), 20);
    assert!(
        pages.more,
        "the twenty-first visible match sets more after the unreadable rows"
    );
    let expected_default: Vec<Id> = std::iter::once(mid)
        .chain(old_pages.iter().copied().take(19))
        .collect();
    assert_eq!(
        pages.results.iter().map(|row| row.id).collect::<Vec<_>>(),
        expected_default,
        "the visible matches keep their newest-first, identifier tie-break order"
    );

    // With only one visible match inside the range, `more` is false even
    // though 2,001 unreadable matches precede it.
    let narrowed = Search {
        since: Some(t_mid),
        ..starvation.clone()
    };
    let answer = search(&seeded, &seeded.ada, narrowed).await.unwrap();
    let pages = group(&answer, SearchKind::Page).unwrap();
    assert_eq!(pages.results.len(), 1);
    assert_eq!(pages.results[0].id, mid);
    assert!(!pages.more, "no visible match waits behind the ranged page");

    // The widened page carries every visible match after skipping the
    // unreadable ones, and reports no further visible match.
    let widened = Search {
        older: true,
        before: None,
        ..starvation
    };
    let answer = search(&seeded, &seeded.ada, widened).await.unwrap();
    let pages = group(&answer, SearchKind::Page).unwrap();
    assert_eq!(pages.results.len(), 22);
    assert!(!pages.more);
    let expected_all: Vec<Id> = std::iter::once(mid)
        .chain(old_pages.iter().copied())
        .collect();
    assert_eq!(
        pages.results.iter().map(|row| row.id).collect::<Vec<_>>(),
        expected_all
    );

    // One Library read is bounded on both sides and keeps the newest rows in
    // their established order.
    let library = seeded
        .running
        .test_fields()
        .store
        .reader()
        .page_library(seeded.eve_bot)
        .await
        .unwrap();
    assert_eq!(
        library.pages.len(),
        neha::surface::MAX_LIBRARY_ITEMS,
        "PageLibrary bounds the Pages it loads"
    );
    assert_eq!(
        library.files.len(),
        neha::surface::MAX_LIBRARY_ITEMS,
        "PageLibrary bounds the Files it loads"
    );
    let names: Vec<String> = library.files.iter().map(|file| file.name.clone()).collect();
    assert_eq!(names.first().map(String::as_str), Some("library-cap-1"));
    assert_eq!(names.last().map(String::as_str), Some("library-cap-200"));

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

#[tokio::test(flavor = "multi_thread")]
async fn search_cursor_paginates_older_matches_without_repeating_a_kind() {
    let seeded = seeded().await;
    let mut added = Vec::new();
    for index in 0..25 {
        let message = Id::new();
        added.push(message);
        append_at(
            &seeded,
            &format!("search-cursor:{index}"),
            Timestamp::from_microseconds(1_700_000_000_000_000 + i64::from(index)).unwrap(),
            vec![EventDraft::new(
                EventKind::MessageAdded,
                Author::User(seeded.ada.id),
                json!({
                    "message": message,
                    "chat": seeded.scout_chat,
                    "text": format!("budget follow-up {index}"),
                }),
            )],
        )
        .await;
    }

    // The first page holds 20 Messages (the default page size) and leaves
    // seven older "budget" Messages for the next pages.
    let first = search(&seeded, &seeded.ada, query()).await.unwrap();
    let first_messages = group(&first, SearchKind::Message).expect("Messages match");
    assert_eq!(first_messages.results.len(), 20);
    assert!(first_messages.more);
    assert!(
        group(&first, SearchKind::Bot).is_some(),
        "the first page still lists the matching Bot"
    );
    assert!(group(&first, SearchKind::Page).is_some());
    let mut handled: Vec<Id> = first_messages.results.iter().map(|row| row.id).collect();
    let mut cursor = first.next_cursor.clone();
    {
        let current = cursor
            .as_ref()
            .expect("a page with older matches names a cursor");
        assert!(current.message.is_some());
        assert!(current.bot.is_some());
        assert!(current.file.is_some());
        assert!(current.page.is_some());
    }

    let mut rounds = 0;
    while let Some(before) = cursor.take() {
        let answer = search(
            &seeded,
            &seeded.ada,
            Search {
                before: Some(before),
                ..query()
            },
        )
        .await
        .unwrap();
        if let Some(messages) = group(&answer, SearchKind::Message) {
            assert!(messages.results.len() <= 20);
            handled.extend(messages.results.iter().map(|row| row.id));
        }
        // Kinds exhausted on the first page do not come back on a later page:
        // their cursor position advanced past the only result they showed.
        assert!(
            group(&answer, SearchKind::Bot).is_none(),
            "the Bot kind does not repeat across pages"
        );
        assert!(group(&answer, SearchKind::Page).is_none());
        assert!(group(&answer, SearchKind::File).is_none());
        cursor = answer.next_cursor;
        rounds += 1;
        assert!(rounds < 5, "the cursor chain terminates");
    }
    assert_eq!(
        handled.len(),
        27,
        "the pages cover the two seeded Messages and all 25 added ones once"
    );
    let mut unique = handled;
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 27, "no Message repeats across pages");
    assert!(
        added.iter().all(|message| unique.contains(message)),
        "every added Message is reachable through the cursor"
    );
}
