//! Projection-reader contracts through the real command dispatcher and HTTP routes.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind, PageAccess};
use neha::seq::Seq;
use neha::surface::{CommandCall, GroupCreate};
use neha::time::Timestamp;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sqlx::{Acquire as _, Connection as _, Row as _};

use crate::Running;
use crate::commands::Outcome;
use crate::config::Storage;
use crate::home::Home;
use crate::identity::{Account, Session};
use crate::server::ApiError;
use crate::state::{ActionView, RunStatus};
use crate::store::{AppendRequest, StoreReader};

const PASSWORD: &str = "correct horse battery staple";
const DAY: i64 = 24 * 60 * 60 * 1_000_000;
const NOW_MICROS: i64 = 1_764_112_704_123_456;

enum Fixture {
    Sqlite {
        _directory: tempfile::TempDir,
        home: Home,
        running: Running,
    },
    #[cfg(feature = "postgres")]
    Postgres {
        _directory: tempfile::TempDir,
        running: Running,
        _pool: Arc<sqlx::PgPool>,
        space: Id,
        schema: String,
        url: String,
    },
}

impl Fixture {
    async fn sqlite() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let running = crate::test_support::server::start_with_clock(
            home.clone(),
            0,
            Arc::new(crate::expiry::ManualClock::default()),
        )
        .await
        .unwrap();
        Self::Sqlite {
            _directory: directory,
            home,
            running,
        }
    }

    #[cfg(feature = "postgres")]
    async fn postgres() -> Option<Self> {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            return None;
        };
        let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control = crate::postgres::control_pool_from(&pool).await.unwrap();
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let space = Id::new();
        let server = Arc::new(
            crate::test_support::server::open_postgres_with_clock(
                home.clone(),
                (*pool).clone(),
                control,
                space,
                Arc::new(crate::expiry::ManualClock::default()),
            )
            .await
            .unwrap(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = server.router();
        let running = Running::spawn(
            server,
            listener,
            addr,
            router,
            Seq::ZERO,
            None,
            Storage::Local,
            home.root().to_path_buf(),
        )
        .await
        .unwrap();
        Some(Self::Postgres {
            _directory: directory,
            running,
            _pool: pool,
            space,
            schema,
            url,
        })
    }

    fn running(&self) -> &Running {
        match self {
            Self::Sqlite { running, .. } => running,
            #[cfg(feature = "postgres")]
            Self::Postgres { running, .. } => running,
        }
    }

    fn reader(&self) -> StoreReader {
        self.running().test_fields().store.reader()
    }

    async fn command(&self, user: &User, command: CommandCall) -> Result<Outcome, ApiError> {
        crate::commands::execute(
            &self.running().command_context(),
            &user.account,
            &user.session,
            Id::new(),
            command,
        )
        .await
    }

    async fn command_ok(&self, user: &User, command: CommandCall) -> Value {
        let name = format!("{command:?}");
        self.command(user, command)
            .await
            .unwrap_or_else(|error| panic!("{name} failed: {error:?}"))
            .result
    }

    async fn append(&self, drafts: Vec<EventDraft>, at: Option<Timestamp>) -> Vec<Event> {
        let mut request = AppendRequest::new(Id::new(), "projection-reader-contract", drafts);
        if let Some(at) = at {
            request = request.with_at(at);
        }
        self.running()
            .append_for_test(request)
            .await
            .unwrap()
            .events
    }

    async fn shutdown(self) {
        match self {
            Self::Sqlite { running, .. } => running.shutdown().await,
            #[cfg(feature = "postgres")]
            Self::Postgres { running, .. } => running.shutdown().await,
        }
    }

    async fn set_run_usage(&self, run: Id, uncached_input: i64) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                sqlx::query("UPDATE proj_runs SET usage_uncached_input = ? WHERE run_id = ?")
                    .bind(uncached_input)
                    .bind(run.to_string())
                    .execute(&mut connection)
                    .await
                    .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                crate::postgres::space_raw_query(
                    *space,
                    "UPDATE proj_runs SET usage_uncached_input = $2 \
                     WHERE space_id = $1 AND run_id = $3",
                )
                .bind(*space.as_uuid())
                .bind(uncached_input)
                .bind(run.to_string())
                .execute(&**_pool)
                .await
                .unwrap();
            }
        }
    }

    async fn set_run_started_null(&self, run: Id) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                sqlx::query("UPDATE proj_runs SET started_at = NULL WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&mut connection)
                    .await
                    .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                crate::postgres::space_raw_query(
                    *space,
                    "UPDATE proj_runs SET started_at = NULL WHERE space_id = $1 AND run_id = $2",
                )
                .bind(*space.as_uuid())
                .bind(run.to_string())
                .execute(&**_pool)
                .await
                .unwrap();
            }
        }
    }

    async fn plugin_query_plan(&self) -> String {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                let rows = sqlx::query(
                    "EXPLAIN QUERY PLAN SELECT seq FROM events \
                     WHERE kind IN ('neha.plugin.installed', 'neha.plugin.updated', \
                     'neha.plugin.removed') AND seq > 0 ORDER BY kind, seq",
                )
                .fetch_all(&mut connection)
                .await
                .unwrap();
                rows.iter()
                    .map(|row| row.get::<String, _>("detail"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut connection = _pool.acquire().await.unwrap();
                let mut transaction = connection.begin().await.unwrap();
                sqlx::query("SET LOCAL enable_seqscan = off")
                    .execute(&mut *transaction)
                    .await
                    .unwrap();
                let rows = crate::postgres::space_raw_query(
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT seq FROM events \
                     WHERE space_id = $1 AND kind IN ($2, $3, $4) AND seq > $5 ORDER BY kind, seq",
                )
                .bind(*space.as_uuid())
                .bind(EventKind::PluginInstalled.as_str())
                .bind(EventKind::PluginUpdated.as_str())
                .bind(EventKind::PluginRemoved.as_str())
                .bind(0_i64)
                .fetch_all(&mut *transaction)
                .await
                .unwrap();
                rows.iter()
                    .map(|row| row.get::<String, _>("QUERY PLAN"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
    }

    async fn assert_event_index_idempotent(&self) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                crate::schema::migrate(&mut connection).await.unwrap();
                crate::schema::migrate(&mut connection).await.unwrap();
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM sqlite_master \
                     WHERE type = 'index' AND name = 'events_kind_seq'",
                )
                .fetch_one(&mut connection)
                .await
                .unwrap();
                assert_eq!(count, 1);
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { schema, url, .. } => {
                let mut connection = sqlx::postgres::PgConnection::connect(url).await.unwrap();
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "SET search_path TO {schema}, public"
                )))
                .execute(&mut connection)
                .await
                .unwrap();
                for _ in 0..2 {
                    sqlx::query(
                        "CREATE INDEX IF NOT EXISTS events_kind_seq \
                         ON events(space_id, kind, seq)",
                    )
                    .execute(&mut connection)
                    .await
                    .unwrap();
                }
                let count: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM pg_indexes \
                     WHERE schemaname = current_schema() AND indexname = 'events_kind_seq'",
                )
                .fetch_one(&mut connection)
                .await
                .unwrap();
                assert_eq!(count, 1);
            }
        }
    }

    #[cfg(feature = "postgres")]
    async fn assert_wrong_space_is_invisible(&self, foreign_chat: Id) {
        let Self::Postgres { _pool, space, .. } = self else {
            unreachable!("the PostgreSQL fixture owns this assertion")
        };
        let foreign_space = Id::new();
        let foreign_message = Id::new();
        crate::postgres::space_raw_query(
            foreign_space,
            "INSERT INTO proj_messages \
             (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted) \
             VALUES ($1, $2, $3, $4, 'foreign', 'foreign', 0, 1, '[]', '[]', 0, 0)",
        )
        .bind(*foreign_space.as_uuid())
        .bind(foreign_message.to_string())
        .bind(foreign_chat.to_string())
        .bind(json!({"kind": "user", "id": Id::new()}).to_string())
        .execute(&**_pool)
        .await
        .unwrap();
        let rows = self
            .reader()
            .messages_after(foreign_chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert!(rows.is_empty(), "another Space's row leaked: {rows:?}");
        assert_ne!(*space, foreign_space);
    }
}

struct User {
    account: Account,
    session: Session,
    token: String,
}

async fn join(fixture: &Fixture, secret: &str, name: &str) -> User {
    let response = reqwest::Client::new()
        .post(format!("{}/api/join", fixture.running().url()))
        .json(&json!({"secret": secret, "display_name": name, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{:?}",
        response.text().await
    );
    let body: Value = response.json().await.unwrap();
    let account: Account = serde_json::from_value(body["account"].clone()).unwrap();
    let token = body["token"].as_str().unwrap().to_owned();
    let session = fixture
        .running()
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap()
        .session;
    User {
        account,
        session,
        token,
    }
}

async fn owner(fixture: &Fixture) -> User {
    let invite = fixture.running().invite.clone().unwrap();
    let secret = invite.split_once('#').unwrap().1;
    join(fixture, secret, "Ada").await
}

async fn member(fixture: &Fixture, owner: &User) -> User {
    let (_, secret) = fixture
        .running()
        .test_fields()
        .identity
        .create_invitation(Id::new(), owner.account.id)
        .await
        .unwrap();
    join(fixture, secret.as_deref().unwrap(), "Grace").await
}

struct Base {
    owner: User,
    member: User,
    bot: Id,
    chat: Id,
    group: Id,
    message: Id,
}

fn draft(kind: EventKind, author: Author, data: Value) -> EventDraft {
    EventDraft::new(kind, author, data)
}

async fn base(fixture: &Fixture) -> Base {
    let owner = owner(fixture).await;
    let member = member(fixture, &owner).await;
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    fixture
        .append(
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner.account.id),
                    json!({"computer": computer, "owner": owner.account.id,
                           "kind": "hosted", "workspace": "/tmp/workspace"}),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner.account.id),
                    json!({"bot": bot, "owner": owner.account.id, "name": "Scout",
                           "computer": computer, "chat": chat}),
                ),
                draft(
                    EventKind::ChatCreated,
                    Author::User(owner.account.id),
                    json!({"chat": chat, "owner": owner.account.id, "bot": bot}),
                ),
            ],
            None,
        )
        .await;
    let group: Id = serde_json::from_value(
        fixture
            .command_ok(
                &owner,
                CommandCall::GroupCreate(GroupCreate {
                    name: "Readers".to_owned(),
                    users: vec![member.account.id],
                    bots: vec![bot],
                    public: false,
                }),
            )
            .await["group"]
            .clone(),
    )
    .unwrap();
    let message = Id::new();
    fixture
        .append(
            vec![draft(
                EventKind::MessageAdded,
                Author::User(owner.account.id),
                json!({"message": message, "chat": chat, "text": "anchor"}),
            )],
            None,
        )
        .await;
    Base {
        owner,
        member,
        bot,
        chat,
        group,
        message,
    }
}

async fn blob(fixture: &Fixture, bytes: &'static [u8]) -> String {
    fixture
        .running()
        .test_fields()
        .blobs
        .put(bytes::Bytes::from_static(bytes))
        .await
        .unwrap()
}

async fn add_file(
    fixture: &Fixture,
    base: &Base,
    chat: Id,
    author: Author,
    name: &str,
    bytes: &'static [u8],
) -> Id {
    let file = Id::new();
    let sha256 = blob(fixture, bytes).await;
    let mut event = draft(
        EventKind::FileAdded,
        author,
        json!({"file": file, "chat": chat, "name": name,
               "media_type": "application/octet-stream", "size": bytes.len(),
               "sha256": sha256}),
    );
    if matches!(author, Author::Bot(_)) {
        event = event.acting(base.owner.account.id);
    }
    fixture.append(vec![event], None).await;
    file
}

async fn http_get(fixture: &Fixture, user: &User, path: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{}{path}", fixture.running().url()))
        .bearer_auth(&user.token)
        .send()
        .await
        .unwrap()
}

async fn content_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    let first = Id::new();
    let second = Id::new();
    let events = fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": first, "chat": base.chat, "text": "first"}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": second, "chat": base.chat, "text": "second"}),
                ),
            ],
            None,
        )
        .await;
    let boundary = events.last().unwrap().seq;
    fixture
        .append(
            vec![
                draft(
                    EventKind::ChatCompacted,
                    Author::Bot(base.bot),
                    json!({"chat": base.chat, "bot": base.bot, "thread": null,
                       "up_to_seq": boundary, "summary": "a summary"}),
                )
                .acting(base.owner.account.id),
            ],
            None,
        )
        .await;
    let messages = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: None,
            },
        )
        .await;
    let messages = messages.as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["compacted"], false);
    assert_eq!(messages[1]["compacted"], false);
    assert_eq!(messages[2]["compacted"], true);
    assert_eq!(messages[2]["compacted_summary"], "a summary");
    let after = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: Some(events[0].seq),
            },
        )
        .await;
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["id"], json!(second));

    let root = Id::new();
    let reply = Id::new();
    let newer_root = Id::new();
    let group_events = fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": root, "chat": base.group, "text": "root"}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.member.account.id),
                    json!({"message": reply, "chat": base.group, "text": "reply",
                           "reply_to": root}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": newer_root, "chat": base.group, "text": "newer root"}),
                ),
            ],
            None,
        )
        .await;
    let threads = fixture
        .command_ok(
            &base.owner,
            CommandCall::GroupThreadsList { group: base.group },
        )
        .await;
    let threads = threads.as_array().unwrap();
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[0]["thread"]["id"], json!(newer_root));
    assert_eq!(threads[1]["thread"]["id"], json!(root));
    assert_eq!(threads[1]["thread"]["reply_count"], 1);
    let subagent = Id::new();
    let child = fixture.running().queue_run_for_test_with_subagent(
        base.bot,
        base.group,
        base.owner.account.id,
        Some(subagent),
    );
    {
        let mut state = fixture.running().test_fields().state.write().unwrap();
        let run = state.runs.get_mut(&child).unwrap();
        run.message = root;
        run.subagent_title = Some("Child".to_owned());
    }
    let threads = fixture
        .command_ok(
            &base.owner,
            CommandCall::GroupThreadsList { group: base.group },
        )
        .await;
    let root_row = threads
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["thread"]["id"] == json!(root))
        .unwrap();
    assert_eq!(root_row["background"][0]["subagent"], json!(subagent));
    assert_eq!(root_row["background"][0]["title"], "Child");
    let thread_messages = fixture
        .command_ok(
            &base.member,
            CommandCall::ConversationRead {
                conversation: base.group,
                from: None,
                thread: Some(root),
            },
        )
        .await;
    let thread_messages = thread_messages.as_array().unwrap();
    assert_eq!(thread_messages.len(), 2);
    assert_eq!(thread_messages[0]["id"], json!(root));
    assert_eq!(thread_messages[1]["id"], json!(reply));
    assert!(
        thread_messages
            .iter()
            .all(|message| message["compacted"].is_null())
    );
    let from_thread = fixture
        .command_ok(
            &base.owner,
            CommandCall::ConversationRead {
                conversation: base.group,
                from: Some(group_events[0].seq),
                thread: Some(root),
            },
        )
        .await;
    assert_eq!(from_thread.as_array().unwrap().len(), 1);
    assert_eq!(from_thread[0]["id"], json!(reply));

    let chat_file = add_file(
        fixture,
        &base,
        base.chat,
        Author::User(base.owner.account.id),
        "chat.bin",
        b"chat bytes",
    )
    .await;
    let group_file = add_file(
        fixture,
        &base,
        base.group,
        Author::Bot(base.bot),
        "group.bin",
        b"group bytes",
    )
    .await;
    let bot_file = add_file(
        fixture,
        &base,
        base.chat,
        Author::Bot(base.bot),
        "bot.bin",
        b"bot bytes",
    )
    .await;
    let files = fixture
        .command_ok(&base.owner, CommandCall::FileList { chat: base.chat })
        .await;
    assert_eq!(files[0]["id"], json!(chat_file));
    assert_eq!(files[1]["id"], json!(bot_file));
    let cursor: Seq = serde_json::from_value(files[0]["seq"].clone()).unwrap();
    let after = fixture
        .reader()
        .files_after(base.chat, cursor)
        .await
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, bot_file);
    assert_eq!(
        http_get(fixture, &base.owner, &format!("/api/files/{chat_file}"))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        http_get(fixture, &base.member, &format!("/api/files/{chat_file}"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        http_get(fixture, &base.member, &format!("/api/files/{group_file}"))
            .await
            .status(),
        StatusCode::OK
    );

    let page = Id::new();
    let other_page = Id::new();
    let page_bytes = blob(fixture, b"<h1>page</h1>").await;
    let created_at = Timestamp::from_microseconds(10 * DAY).unwrap();
    fixture
        .append(
            vec![
                draft(
                    EventKind::PageCreated,
                    Author::Bot(base.bot),
                    json!({"page": page, "source_chat": base.chat, "owner": base.owner.account.id,
                           "bot": base.bot, "title": "Page"}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::PageCreated,
                    Author::Bot(base.bot),
                    json!({"page": other_page, "source_chat": base.chat,
                           "owner": base.owner.account.id, "bot": base.bot, "title": "Other"}),
                )
                .acting(base.owner.account.id),
            ],
            Some(created_at),
        )
        .await;
    let saved_at = Timestamp::from_microseconds(11 * DAY).unwrap();
    fixture
        .append(
            vec![
                draft(
                    EventKind::PageSaved,
                    Author::Bot(base.bot),
                    json!({"page": page, "version": 1, "media_type": "text/html",
                       "size": 12, "sha256": page_bytes}),
                )
                .acting(base.owner.account.id),
            ],
            Some(saved_at),
        )
        .await;
    let library = fixture
        .command_ok(&base.owner, CommandCall::PageLibrary { bot: base.bot })
        .await;
    assert_eq!(library["pages"][0]["id"], json!(page));
    assert_eq!(library["pages"][1]["id"], json!(other_page));
    assert_eq!(library["files"][0]["id"], json!(group_file));
    assert_eq!(library["files"][1]["id"], json!(bot_file));
    assert_eq!(
        http_get(fixture, &base.member, &format!("/api/pages/{page}/content"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    fixture
        .append(
            vec![draft(
                EventKind::PageAccessChanged,
                Author::User(base.owner.account.id),
                json!({"page": page, "previous": PageAccess::OwnerOnly,
                       "access": PageAccess::People { users: vec![base.member.account.id] }}),
            )],
            None,
        )
        .await;
    let shared = http_get(fixture, &base.member, &format!("/api/pages/{page}/content")).await;
    assert_eq!(shared.status(), StatusCode::OK);
    assert_eq!(shared.bytes().await.unwrap(), b"<h1>page</h1>".as_slice());
    let shown = fixture
        .command_ok(&base.member, CommandCall::PageShow { page })
        .await;
    assert_eq!(shown["id"], json!(page));

    fixture
        .append(
            vec![draft(
                EventKind::PageDeleted,
                Author::User(base.owner.account.id),
                json!({"page": page,
                       "access": PageAccess::People { users: vec![base.member.account.id] },
                       "source_chat": base.chat}),
            )],
            None,
        )
        .await;
    assert!(
        fixture
            .command(&base.member, CommandCall::PageShow { page })
            .await
            .is_err()
    );
    assert_eq!(
        http_get(fixture, &base.member, &format!("/api/pages/{page}/content"))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let library = fixture
        .command_ok(&base.owner, CommandCall::PageLibrary { bot: base.bot })
        .await;
    assert_eq!(library["pages"].as_array().unwrap().len(), 1);
    assert_eq!(library["pages"][0]["id"], json!(other_page));

    fixture
        .append(
            vec![draft(
                EventKind::GroupDeleted,
                Author::User(base.owner.account.id),
                json!({"group": base.group, "deleted_by": base.owner.account.id,
                       "members": [base.owner.account.id, base.member.account.id]}),
            )],
            None,
        )
        .await;
    assert!(
        fixture
            .command(
                &base.member,
                CommandCall::ConversationRead {
                    conversation: base.group,
                    from: None,
                    thread: None,
                },
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(&base.member, CommandCall::FileList { chat: base.group },)
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_content_readers_contract() {
    let fixture = Fixture::sqlite().await;
    content_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_content_readers_contract() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    content_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown().await;
}

async fn terminal_run(
    fixture: &Fixture,
    base: &Base,
    status: RunStatus,
    usage: neha::usage::Usage,
    at: Timestamp,
    image: Option<String>,
) -> Id {
    let run = Id::new();
    let command = Id::new();
    let mut drafts = vec![
        draft(
            EventKind::RunQueued,
            Author::Bot(base.bot),
            json!({"run": run, "chat": base.chat, "bot": base.bot,
                   "command": command, "message": base.message, "settles_command": false}),
        )
        .acting(base.owner.account.id),
        draft(
            EventKind::RunStarted,
            Author::Bot(base.bot),
            json!({"run": run, "chat": base.chat, "bot": base.bot,
                   "command": command, "message": base.message}),
        )
        .acting(base.owner.account.id),
    ];
    let has_image = image.is_some();
    if let Some(image) = image {
        let action = Id::new();
        drafts.push(
            draft(
                EventKind::ActionStarted,
                Author::Bot(base.bot),
                json!({"run": run, "step": 1, "action": action,
                       "tool": "screenshot", "arguments": {}}),
            )
            .acting(base.owner.account.id),
        );
        drafts.push(
            draft(
                EventKind::ActionFinished,
                Author::Bot(base.bot),
                json!({"run": run, "step": 1, "action": action,
                       "tool": "screenshot", "status": "succeeded", "output": "ok",
                       "image": image}),
            )
            .acting(base.owner.account.id),
        );
    }
    drafts.push(
        draft(
            EventKind::RunStep,
            Author::Bot(base.bot),
            json!({"run": run, "step": 1, "usage": usage,
                   "tool_calls": if has_image { 1 } else { 0 }}),
        )
        .acting(base.owner.account.id),
    );
    drafts.push(
        draft(
            EventKind::RunFinished,
            Author::Bot(base.bot),
            json!({"run": run, "status": status, "reply": null,
                   "usage": usage, "error": null}),
        )
        .acting(base.owner.account.id),
    );
    fixture.append(drafts, Some(at)).await;
    run
}

async fn run_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    let now = Timestamp::from_microseconds(NOW_MICROS).unwrap();
    let usage = neha::usage::Usage {
        uncached_input: 10,
        cache_read: 2,
        cache_write: 1,
        output: 3,
        reasoning: 4,
    };
    let image = blob(fixture, b"terminal image").await;
    let terminal = terminal_run(
        fixture,
        &base,
        RunStatus::Succeeded,
        usage,
        now,
        Some(image.clone()),
    )
    .await;
    {
        let mut state = fixture.running().test_fields().state.write().unwrap();
        let hot = state.runs.get_mut(&terminal).unwrap();
        hot.error = Some("stale Hot error".to_owned());
        hot.actions.clear();
        hot.steps.clear();
    }
    let projected = fixture.reader().run_by_id(terminal).await.unwrap().unwrap();
    serde_json::to_value(&projected).unwrap();
    let shown = fixture
        .command_ok(&base.owner, CommandCall::RunShow { run: terminal })
        .await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["usage"], json!(usage));
    assert_eq!(shown["actions"].as_array().unwrap().len(), 1);
    assert_eq!(shown["steps"].as_array().unwrap().len(), 1);
    assert!(shown["error"].is_null());
    assert!(shown.get("position").is_none());
    assert!(
        fixture
            .command(&base.member, CommandCall::RunShow { run: terminal })
            .await
            .is_err()
    );
    let terminal_action = shown["actions"][0]["id"].as_str().unwrap();
    let picture = http_get(
        fixture,
        &base.owner,
        &format!("/api/runs/{terminal}/actions/{terminal_action}/image"),
    )
    .await;
    assert_eq!(picture.status(), StatusCode::OK);
    assert_eq!(picture.bytes().await.unwrap(), b"terminal image".as_slice());
    assert_eq!(
        http_get(
            fixture,
            &base.member,
            &format!("/api/runs/{terminal}/actions/{terminal_action}/image"),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    let stop = fixture
        .command(&base.owner, CommandCall::RunStop { run: terminal })
        .await
        .err()
        .unwrap();
    assert!(stop.message().contains("already finished"));

    let cancelled = terminal_run(
        fixture,
        &base,
        RunStatus::Cancelled,
        neha::usage::Usage::default(),
        now,
        None,
    )
    .await;
    let projected = fixture.reader().run_by_id(terminal).await.unwrap().unwrap();
    assert_eq!(projected.status, RunStatus::Succeeded);
    let stopped = fixture
        .command(&base.owner, CommandCall::RunStop { run: cancelled })
        .await
        .unwrap();
    assert_eq!(stopped.result["status"], "cancelled");
    assert!(stopped.committed.is_none());
    assert!(stopped.events.is_empty());
    fixture
        .running()
        .test_fields()
        .state
        .write()
        .unwrap()
        .runs
        .remove(&cancelled);
    assert!(
        fixture
            .command(&base.owner, CommandCall::RunShow { run: cancelled },)
            .await
            .is_err()
    );

    let first = fixture
        .running()
        .queue_run_for_test(base.bot, base.chat, base.owner.account.id);
    let second = fixture
        .running()
        .queue_run_for_test(base.bot, base.chat, base.owner.account.id);
    let active_image = blob(fixture, b"active image").await;
    let active_action = Id::new();
    {
        let mut state = fixture.running().test_fields().state.write().unwrap();
        let first = state.runs.get_mut(&first).unwrap();
        first.seq = Seq::from_i64(100).unwrap();
        first.cwd = Some("/hot/workspace".to_owned());
        first.once_grant = Some("/hot/grant".to_owned());
        first.actions.push(ActionView {
            id: active_action,
            step: 1,
            tool: "screenshot".to_owned(),
            arguments: json!({}),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: "ok".to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: Some(active_image),
        });
        state.runs.get_mut(&second).unwrap().seq = Seq::from_i64(101).unwrap();
    }
    assert!(fixture.reader().run_by_id(first).await.unwrap().is_none());
    let first_shown = fixture
        .command_ok(&base.owner, CommandCall::RunShow { run: first })
        .await;
    assert_eq!(first_shown["status"], "queued");
    assert_eq!(first_shown["position"], 1);
    assert_eq!(first_shown["cwd"], "/hot/workspace");
    let second_shown = fixture
        .command_ok(&base.owner, CommandCall::RunShow { run: second })
        .await;
    assert_eq!(second_shown["position"], 2);
    let active = http_get(
        fixture,
        &base.owner,
        &format!("/api/runs/{first}/actions/{active_action}/image"),
    )
    .await;
    assert_eq!(active.status(), StatusCode::OK);
    assert_eq!(active.bytes().await.unwrap(), b"active image".as_slice());
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_run_readers_contract() {
    let fixture = Fixture::sqlite().await;
    run_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_run_readers_contract() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    run_contract(&fixture).await;
    fixture.shutdown().await;
}

fn usage(uncached_input: u64) -> neha::usage::Usage {
    neha::usage::Usage {
        uncached_input,
        ..neha::usage::Usage::default()
    }
}

async fn usage_and_plugin_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    let now = Timestamp::from_microseconds(NOW_MICROS).unwrap();
    let old = terminal_run(
        fixture,
        &base,
        RunStatus::Succeeded,
        usage(1),
        Timestamp::from_microseconds(now.as_microseconds() - 31 * DAY).unwrap(),
        None,
    )
    .await;
    let twenty = terminal_run(
        fixture,
        &base,
        RunStatus::Succeeded,
        usage(2),
        Timestamp::from_microseconds(now.as_microseconds() - 20 * DAY).unwrap(),
        None,
    )
    .await;
    let _eight = terminal_run(
        fixture,
        &base,
        RunStatus::Succeeded,
        usage(3),
        Timestamp::from_microseconds(now.as_microseconds() - 8 * DAY).unwrap(),
        None,
    )
    .await;
    let _one = terminal_run(
        fixture,
        &base,
        RunStatus::Succeeded,
        usage(4),
        Timestamp::from_microseconds(now.as_microseconds() - DAY).unwrap(),
        None,
    )
    .await;
    let future = terminal_run(
        fixture,
        &base,
        RunStatus::Succeeded,
        usage(5),
        Timestamp::from_microseconds(now.as_microseconds() + DAY).unwrap(),
        None,
    )
    .await;
    let queued = Id::new();
    fixture
        .append(
            vec![
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({"run": queued, "chat": base.chat, "bot": base.bot,
                       "command": Id::new(), "message": base.message,
                       "settles_command": false}),
                )
                .acting(base.owner.account.id),
            ],
            Some(now),
        )
        .await;
    let aggregate = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(aggregate.total.uncached_input, 15);
    assert_eq!(aggregate.last_30_days.uncached_input, 9);
    assert_eq!(aggregate.last_7_days.uncached_input, 4);
    assert_eq!(
        aggregate.since,
        Some(Timestamp::from_microseconds(now.as_microseconds() - 31 * DAY).unwrap())
    );
    let bots = fixture.command_ok(&base.owner, CommandCall::BotList).await;
    let bot = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!(base.bot))
        .unwrap();
    assert_eq!(bot["usage"]["total"]["uncached_input"], 15);
    assert_eq!(bot["usage"]["last_30_days"]["uncached_input"], 9);
    assert_eq!(bot["usage"]["last_7_days"]["uncached_input"], 4);
    let shown = fixture
        .command_ok(&base.owner, CommandCall::BotShow { bot: base.bot })
        .await;
    assert_eq!(shown["bot"]["usage"]["total"]["uncached_input"], 15);

    fixture.set_run_started_null(future).await;
    let aggregate = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(aggregate.total.uncached_input, 10);
    assert_eq!(aggregate.last_30_days.uncached_input, 9);
    assert_eq!(aggregate.last_7_days.uncached_input, 4);
    fixture.set_run_usage(old, i64::MAX).await;
    fixture.set_run_usage(twenty, i64::MAX).await;
    let aggregate = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(aggregate.total.uncached_input, u64::MAX);

    let plugin = Id::new();
    let installed = fixture
        .append(
            vec![draft(
                EventKind::PluginInstalled,
                Author::User(base.owner.account.id),
                json!({"plugin": plugin, "name": "reports", "version": "1.0.0",
                       "digest": "a".repeat(64), "source": "https://example.com/reports",
                       "servers": [], "skills": []}),
            )],
            None,
        )
        .await
        .remove(0);
    let updated = fixture
        .append(
            vec![draft(
                EventKind::PluginUpdated,
                Author::User(base.owner.account.id),
                json!({"plugin": plugin, "name": "reports", "version": "2.0.0",
                       "digest": "b".repeat(64), "source": "https://example.com/reports",
                       "servers": [], "skills": []}),
            )],
            None,
        )
        .await
        .remove(0);
    let removed = fixture
        .append(
            vec![draft(
                EventKind::PluginRemoved,
                Author::User(base.owner.account.id),
                json!({"plugin": plugin}),
            )],
            None,
        )
        .await
        .remove(0);
    let kinds = [
        EventKind::PluginInstalled,
        EventKind::PluginUpdated,
        EventKind::PluginRemoved,
    ];
    let events = fixture
        .reader()
        .plugin_events(&kinds, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        vec![installed.seq, updated.seq, removed.seq]
    );
    assert!(events.iter().all(|event| kinds.contains(&event.kind)));
    let page = fixture
        .reader()
        .plugin_events(&kinds, installed.seq, Some(1))
        .await
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].seq, updated.seq);
    let plan = fixture.plugin_query_plan().await;
    assert!(plan.contains("events_kind_seq"), "plugin scan plan: {plan}");
    fixture.assert_event_index_idempotent().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_usage_and_plugin_contract() {
    let fixture = Fixture::sqlite().await;
    usage_and_plugin_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_usage_and_plugin_contract() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    usage_and_plugin_contract(&fixture).await;
    fixture.shutdown().await;
}
