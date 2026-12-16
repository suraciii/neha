//! Offline SQLite-to-PostgreSQL migration through the real CLI.

#![cfg(all(feature = "postgres", unix))]

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, StandingOutcome, StandingSchedule, StandingTrigger,
    StandingWorkAdded, StandingWorkFired,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_host::{HOST_SCHEMA_VERSION, HostStore};
use neha_space::secrets::Secrets;
use neha_space::test_support::manifest_version;
use neha_space::test_support::postgres::{
    RETIRED_V39_TABLES, V37_TABLES, V38_PROJECTION_TABLES, V38_TABLES, V40_TABLES, V44_TABLES,
    V45_TABLES,
};
use neha_space::{Home, Store};
use serde_json::json;
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Connection, PgConnection, SqliteConnection};
use uuid::Uuid;

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const PASSWORD: &str = "correct horse battery staple";

/// Child process used by migration fixtures that need a direct Space server.
#[tokio::test]
#[ignore]
async fn direct_space_server_child() {
    let home = std::env::var_os("NEHA_TEST_DIRECT_HOME").expect("the direct Space home");
    let running = neha_space::server::start(Home::resolve(home).unwrap(), 0)
        .await
        .expect("the direct Space server starts");
    println!("Neha is listening on {}", running.url());
    tokio::signal::ctrl_c()
        .await
        .expect("the direct Space server waits for a signal");
    running.shutdown().await;
}

struct Seed {
    root: PathBuf,
    space: Id,
    account: Id,
    password_hash: String,
    master_key: Vec<u8>,
}

async fn seed_space(root: &Path, id: Id) -> Seed {
    let home = Home::open(root).unwrap();
    let store = Arc::new(
        Store::open_with_space(&home, Some(&id.to_string()))
            .await
            .unwrap(),
    );
    let account = Id::new();
    let db = sqlx::SqlitePool::connect(&format!("sqlite://{}", home.db_path().display()))
        .await
        .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    sqlx::query(
        "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at) \
         VALUES (?1, 'Ada', ?2, 1, ?3)",
    )
    .bind(account.to_string())
    .bind(neha_host::test_support::password_hash(PASSWORD))
    .bind(now)
    .execute(&db)
    .await
    .unwrap();
    db.close().await;
    store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "migration:fixture",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(account),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
        ))
        .await
        .unwrap();
    let secrets = Secrets::load(&home, store.clone(), store.space_scope().to_owned())
        .await
        .unwrap();
    let provider = Id::new();
    secrets
        .store_provider_key(provider, "provider-secret")
        .await
        .unwrap();
    secrets.worker_token(Id::new()).await.unwrap();
    let entry = Id::new();
    let generation = Id::new();
    let ciphertext = secrets
        .seal_vault_value(entry, account, generation, "vault-secret")
        .unwrap();
    let mut database = open_sqlite(&home.db_path()).await;
    sqlx::query("INSERT INTO vault_values (entry, owner, sealed, ciphertext) VALUES (?, ?, ?, ?)")
        .bind(entry.to_string())
        .bind(account.to_string())
        .bind(generation.to_string())
        .bind(ciphertext)
        .execute(&mut database)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO push_subscriptions \
         (endpoint, account_id, session_id, p256dh, auth, created_at) \
         VALUES ('https://push.example/one', ?, NULL, 'p256dh', 'auth', 1)",
    )
    .bind(account.to_string())
    .execute(&mut database)
    .await
    .unwrap();
    sqlx::query("INSERT OR IGNORE INTO meta (key, value) VALUES ('legacy_import_done', '1')")
        .execute(&mut database)
        .await
        .unwrap();
    let password_hash: String =
        sqlx::query_scalar("SELECT password_hash FROM accounts WHERE id = ?")
            .bind(account.to_string())
            .fetch_one(&mut database)
            .await
            .unwrap();
    database.close().await.unwrap();
    drop(secrets);
    Arc::try_unwrap(store)
        .ok()
        .expect("the store is no longer shared")
        .close()
        .await
        .unwrap();
    let mut checkpoint = open_sqlite(&home.db_path()).await;
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut checkpoint)
        .await
        .unwrap();
    checkpoint.close().await.unwrap();
    let master_key = fs::read(root.join("secrets").join("master.key")).unwrap();
    Seed {
        root: root.to_path_buf(),
        space: id,
        account,
        password_hash,
        master_key,
    }
}

async fn append_rich_migration_corpus(seed: &Seed) -> i64 {
    let home = Home::open(&seed.root).unwrap();
    let store = Store::open_with_space(&home, Some(&seed.space.to_string()))
        .await
        .unwrap();
    let owner = seed.account;
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let file = Id::new();
    let root = Id::new();
    let run = Id::new();
    let action = Id::new();
    let approval = Id::new();
    let question = Id::new();
    let card_message = Id::new();
    let page = Id::new();
    let group = Id::new();
    let group_root = Id::new();
    let group_message = Id::new();
    let task = Id::new();
    let work = Id::new();
    let scheduled = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let run_data = json!({
        "run":run,"chat":chat,"bot":bot,"command":Id::new(),"message":root,
    });
    let work_data = StandingWorkAdded {
        work,
        bot,
        conversation: chat,
        creator: owner,
        name: "migration-standing".to_owned(),
        trigger: StandingTrigger::Schedule(StandingSchedule {
            at: Some(scheduled),
            ..StandingSchedule::default()
        }),
        prompt: "do the standing work".to_owned(),
        time_zone: "UTC".to_owned(),
    };
    let drafts = vec![
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer":computer,"owner":owner,"kind":"hosted","workspace":"/tmp/migration"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot":bot,"owner":owner,"name":"Scout","computer":computer,"chat":chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat":chat,"owner":owner,"bot":bot}),
        ),
        EventDraft::new(
            EventKind::FileAdded,
            Author::User(owner),
            json!({"file":file,"chat":chat,"name":"Grüße.csv","media_type":"text/csv","size":7,"sha256":"a".repeat(64)}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":root,"chat":chat,"text":"Grüße Σ 中文 %_\\"}),
        ),
        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), run_data.clone()).acting(owner),
        EventDraft::new(EventKind::RunStarted, Author::Bot(bot), run_data.clone()).acting(owner),
        EventDraft::new(
            EventKind::RunAccess,
            Author::Bot(bot),
            json!({"run":run,"full_access":false,"grants":[],"cwd_writable":false}),
        ).acting(owner),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({"run":run,"step":1,"content":"Working","calls":[{"call":"call-1","tool":"shell","arguments":{"command":"true"}}],"usage":{"uncached_input":3,"cache_read":4,"cache_write":5,"output":6,"reasoning":7}}),
        ).acting(owner),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({"run":run,"step":1,"tool_calls":1}),
        ).acting(owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({"run":run,"step":1,"action":action,"tool":"shell","arguments":{"command":"true"}}),
        ).acting(owner),
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(bot),
            json!({"run":run,"step":1,"action":action,"tool":"shell","status":"succeeded","output":"ok","shell":{"exit_code":0,"stdout_sha256":"b".repeat(64),"stdout":"ok","stdout_truncated":false,"stdout_complete":true}}),
        ).acting(owner),
        EventDraft::new(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            json!({
                "approval":approval,"run":run,"bot":bot,"computer":computer,
                "chat":chat,"acting":owner,"action":action,"index":0,"step":1,
                "call":"call-1","tool":"shell","arguments":{"command":"true"},
                "summary":"shell: true","reason":"first_use_local","lasting_scope":null,
                "cautions":["not_undoable"],"handoff":true,
            }),
        ).acting(owner),
        EventDraft::new(
            EventKind::ApprovalDecided,
            Author::User(owner),
            json!({"approval":approval,"run":run,"allow":true,"lasting":false,"user":owner}),
        ).acting(owner),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({"message":card_message,"chat":chat,"text":"Continue?","run":run,"card":{"kind":"question","question":question,"input":{"text":"Continue?"}}}),
        ).acting(owner),
        EventDraft::new(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            json!({"question":question,"message":card_message,"run":run,"chat":chat,"bot":bot,"acting":owner,"step":1,"index":0,"call":"call-1","input":{"text":"Continue?"},"expires_at":null}),
        ).acting(owner),
        EventDraft::new(
            EventKind::PageCreated,
            Author::Bot(bot),
            json!({"page":page,"owner":owner,"bot":bot,"source_chat":chat,"title":"Report"}),
        ).acting(owner),
        EventDraft::new(
            EventKind::PageSaved,
            Author::Bot(bot),
            json!({"page":page,"version":1,"media_type":"text/html","size":5,"sha256":"c".repeat(64)}),
        ).acting(owner),
        EventDraft::new(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            json!({"chat":chat,"bot":bot,"up_to_seq":Seq::from_i64(6).unwrap(),"summary":"Summary"}),
        ).acting(owner),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group":group,"owner":owner,"name":"Migration"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message":group_root,"chat":group,"text":"Group root"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({"message":group_message,"chat":group,"text":"Bot activity","reply_to":group_root}),
        ).acting(owner),
        EventDraft::new(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({"task":task,"group":group,"root_message":group_root,"owner":owner,"state":"ready"}),
        ),
        EventDraft::new(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            serde_json::to_value(work_data).unwrap(),
        ).acting(owner),
        EventDraft::new(
            EventKind::StandingWorkFired,
            Author::Bot(bot),
            json!({"work":work,"scheduled_at":scheduled,"outcome":{"kind":"started","run":run}}),
        ).acting(owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run":run,"status":"succeeded","error":null,"usage":null,"reply":null}),
        ).acting(owner),
    ];
    let appended = store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "migration:rich".to_owned(),
            drafts,
        ))
        .await
        .unwrap();
    let last = appended.events.last().unwrap().seq.as_i64();
    store.close().await.unwrap();
    last
}

async fn open_sqlite(path: &Path) -> SqliteConnection {
    SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false),
    )
    .await
    .unwrap()
}

async fn seed_standing_work(seed: &Seed) -> Timestamp {
    let home = Home::open(&seed.root).unwrap();
    let store = Store::open_with_space(&home, Some(&seed.space.to_string()))
        .await
        .unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let due = Timestamp::from_microseconds(4_102_444_800_000_000).unwrap();
    let work_data = StandingWorkAdded {
        work,
        bot,
        conversation: chat,
        creator: seed.account,
        name: "future".to_owned(),
        trigger: StandingTrigger::Schedule(StandingSchedule {
            at: Some(due),
            ..StandingSchedule::default()
        }),
        prompt: "do the work".to_owned(),
        time_zone: "UTC".to_owned(),
    };
    store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "migration:standing-work",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(seed.account),
                    json!({
                        "computer": computer,
                        "owner": seed.account,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace"
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(seed.account),
                    json!({
                        "bot": bot,
                        "owner": seed.account,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(seed.account),
                    json!({"chat": chat, "owner": seed.account, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::StandingWorkAdded,
                    Author::Bot(bot),
                    serde_json::to_value(&work_data).unwrap(),
                )
                .acting(seed.account),
            ],
        ))
        .await
        .unwrap();
    store.close().await.unwrap();
    due
}

async fn seed_overdue_standing_run(seed: &Seed, scheduled_at: Timestamp) {
    let home = Home::open(&seed.root).unwrap();
    let store = Store::open_with_space(&home, Some(&seed.space.to_string()))
        .await
        .unwrap();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let work = Id::new();
    let run = Id::new();
    let work_data = StandingWorkAdded {
        work,
        bot,
        conversation: chat,
        creator: seed.account,
        name: "overdue".to_owned(),
        trigger: StandingTrigger::Schedule(StandingSchedule {
            at: Some(scheduled_at),
            ..StandingSchedule::default()
        }),
        prompt: "do the work".to_owned(),
        time_zone: "UTC".to_owned(),
    };
    let firing = StandingWorkFired {
        work,
        scheduled_at,
        manual: false,
        outcome: StandingOutcome::Started { run, check: None },
    };
    store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "migration:overdue-standing-work",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(seed.account),
                    json!({
                        "computer": computer,
                        "owner": seed.account,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace"
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(seed.account),
                    json!({
                        "bot": bot,
                        "owner": seed.account,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(seed.account),
                    json!({"chat": chat, "owner": seed.account, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::StandingWorkAdded,
                    Author::Bot(bot),
                    serde_json::to_value(&work_data).unwrap(),
                )
                .acting(seed.account),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "settles_command": false,
                        "origin": "standing_work",
                        "standing_work": work,
                        "quiet": true,
                        "standing_scheduled_at": scheduled_at
                    }),
                )
                .acting(seed.account),
                EventDraft::new(
                    EventKind::StandingWorkFired,
                    Author::Bot(bot),
                    serde_json::to_value(&firing).unwrap(),
                )
                .acting(seed.account),
            ],
        ))
        .await
        .unwrap();
    store.close().await.unwrap();
}

struct PgTarget {
    base: String,
    schema: String,
    owner: String,
    role: String,
    owner_url: String,
    runtime_url: String,
    catalog_url: String,
    admin: PgPool,
    runtime: PgPool,
    catalog: PgPool,
}

impl PgTarget {
    async fn new() -> Option<Self> {
        let base = neha_space::test_support::postgres::test_database_url()?;
        let schema = format!("neha_migrate_{}", Uuid::new_v4().simple());
        let owner = format!("neha_migrate_owner_{}", Uuid::new_v4().simple());
        let role = format!("neha_migrate_{}", Uuid::new_v4().simple());
        let mut connection = PgConnection::connect(&base).await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {owner} LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS;\n\
             CREATE ROLE {role} LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS;\n\
             CREATE SCHEMA {schema} AUTHORIZATION {owner};\n"
        )))
        .execute(&mut connection)
        .await
        .unwrap();
        // Converge the shared catalog role once per test binary so reused local
        // databases get the expected password while subsequent tests skip the
        // global advisory lock.
        static MIGRATE_READER_READY: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        MIGRATE_READER_READY
            .get_or_init(|| async {
                sqlx::query(
                    "DO $$ BEGIN PERFORM pg_advisory_xact_lock(734_220_004); \
                     IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'neha_migrate_reader') THEN \
                     CREATE ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
                     END IF; \
                     ALTER ROLE neha_migrate_reader LOGIN PASSWORD 'neha_migrate' NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE; \
                     END $$",
                )
                .execute(&mut connection)
                .await
                .unwrap();
            })
            .await;
        connection.close().await.unwrap();
        let mut admin_url = reqwest::Url::parse(&base).unwrap();
        admin_url
            .query_pairs_mut()
            .append_pair("options", &format!("-c search_path={schema},public"));
        let mut owner_url = admin_url.clone();
        owner_url.set_username(&owner).unwrap();
        owner_url.set_password(Some("neha_migrate")).unwrap();
        let mut runtime_url = admin_url.clone();
        runtime_url.set_username(&role).unwrap();
        runtime_url.set_password(Some("neha_migrate")).unwrap();
        let mut catalog_url = admin_url.clone();
        catalog_url.set_username("neha_migrate_reader").unwrap();
        catalog_url.set_password(Some("neha_migrate")).unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(2)
            .connect(admin_url.as_str())
            .await
            .unwrap();
        let runtime = PgPoolOptions::new()
            .max_connections(2)
            .connect(runtime_url.as_str())
            .await
            .unwrap();
        let catalog = PgPoolOptions::new()
            .max_connections(2)
            .connect(catalog_url.as_str())
            .await
            .unwrap();
        Some(Self {
            base,
            schema,
            owner,
            role,
            owner_url: owner_url.to_string(),
            runtime_url: runtime_url.to_string(),
            catalog_url: catalog_url.to_string(),
            admin,
            runtime,
            catalog,
        })
    }

    fn env(&self) -> Vec<(String, String)> {
        vec![
            (
                "NEHA_PG_INIT_DATABASE_URL".to_owned(),
                self.owner_url.clone(),
            ),
            ("NEHA_DATABASE_URL".to_owned(), self.runtime_url.clone()),
            (
                "NEHA_PG_CATALOG_DATABASE_URL".to_owned(),
                self.catalog_url.clone(),
            ),
            ("NEHA_PG_RUNTIME_ROLE".to_owned(), self.role.clone()),
        ]
    }

    async fn initialized(&self) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 \
             FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname = 'neha_schema' \
               AND c.relkind IN ('r', 'p', 'v', 'f'))",
        )
        .fetch_one(&self.admin)
        .await
        .unwrap()
    }

    async fn cleanup(self) {
        self.admin.close().await;
        self.runtime.close().await;
        self.catalog.close().await;
        let mut connection = PgConnection::connect(&self.base).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&mut connection)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {}", self.role)))
            .execute(&mut connection)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {}", self.owner)))
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();
    }
}

struct Server {
    child: Child,
    url: String,
    drain: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start(home: &Path, multi: bool, env: &[(String, String)]) -> Self {
        let _ = multi;
        Self::start_direct(home, env)
    }

    fn start_host(home: &Path, env: &[(String, String)]) -> Self {
        Self::start_command(
            home,
            true,
            env,
            &["--role", "host", "--domain", "localhost"],
        )
    }

    /// Starts the direct Space server in an isolated child test process.
    fn start_direct(home: &Path, env: &[(String, String)]) -> Self {
        let mut command = Command::new(std::env::current_exe().expect("the test binary"));
        command
            .args([
                "--exact",
                "migrate_db::direct_space_server_child",
                "--ignored",
                "--nocapture",
            ])
            .env("NEHA_TEST_DIRECT_HOME", home)
            .env("NEHA_LOG", "off")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        clear_server_env(&mut command);
        apply_env(&mut command, env);
        let mut child = command.spawn().expect("the direct Space server starts");
        let mut reader = BufReader::new(child.stdout.take().expect("the server stdout"));
        let mut line = String::new();
        let url = loop {
            if reader.read_line(&mut line).expect("the server line") == 0 {
                let status = child.wait().unwrap();
                panic!("direct Space server exited before readiness: {status}");
            }
            if line.starts_with("Neha is listening on http://") {
                break line.split_whitespace().last().unwrap().to_owned();
            }
            line.clear();
        };
        let drain = std::thread::spawn(move || {
            let mut reader = reader;
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        });
        Self {
            child,
            url,
            drain: Some(drain),
        }
    }

    fn start_command(home: &Path, multi: bool, env: &[(String, String)], extra: &[&str]) -> Self {
        let mut command = Command::new(BIN);
        command.arg("serve");
        if multi {
            command.arg("--multi-space");
        } else {
            command.args(["--domain", "localhost"]);
        }
        command.args(extra);
        command
            .arg("--port")
            .arg("0")
            .env("NEHA_HOME", home)
            .env("XDG_CONFIG_HOME", home.join("xdg"))
            .env("NEHA_LOG", "off")
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        clear_server_env(&mut command);
        apply_env(&mut command, env);
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let url = loop {
            line.clear();
            let read = reader.read_line(&mut line).unwrap();
            if read == 0 {
                let status = child.wait().unwrap();
                panic!("neha serve exited before readiness: {status}");
            }
            if line.starts_with("Neha is listening on http://") {
                break line.split_whitespace().last().unwrap().to_owned();
            }
        };
        let drain = std::thread::spawn(move || {
            let mut reader = reader;
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        });
        Self {
            child,
            url,
            drain: Some(drain),
        }
    }

    fn stop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            Command::new("kill")
                .arg("-TERM")
                .arg(self.child.id().to_string())
                .status()
                .unwrap();
        }
        self.child.wait().unwrap();
        if let Some(drain) = self.drain.take() {
            let _ = drain.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn clear_server_env(command: &mut Command) {
    for name in [
        "NEHA_DATABASE_URL",
        "NEHA_PG_INIT_DATABASE_URL",
        "NEHA_PG_CATALOG_DATABASE_URL",
        "NEHA_PG_RUNTIME_ROLE",
        "NEHA_KEK",
        "NEHA_KEK_FILE",
        "NEHA_SOURCE_KEK",
        "NEHA_SOURCE_KEK_FILE",
        "NEHA_MASTER_KEY",
        "NEHA_DEPLOYMENT_MODE",
        "NEHA_PUBLIC_URL",
        "NEHA_DOMAIN",
        "NEHA_TARGET",
        "NEHA_UI_DIR",
        "NEHA_MULTI_SPACE",
        "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS",
        "NEHA_WORKER_ALWAYS_ON",
    ] {
        command.env_remove(name);
    }
}

fn apply_env(command: &mut Command, env: &[(String, String)]) {
    for (name, value) in env {
        command.env(name, value);
    }
}

fn migrate(
    target: &PgTarget,
    data: &Path,
    dry_run: bool,
    resume: bool,
    extra: &[(String, String)],
) -> Output {
    let mut command = Command::new(BIN);
    command.arg("migrate-db").arg("--data").arg(data);
    if dry_run {
        command.arg("--dry-run");
    }
    if resume {
        command.arg("--resume");
    }
    command.env("NEHA_LOG", "off").env_remove("NEHA_TARGET");
    clear_server_env(&mut command);
    apply_env(&mut command, &target.env());
    apply_env(&mut command, extra);
    command.output().unwrap()
}

fn cli(credential: &Path, arguments: &[&str], extra: &[(String, String)]) -> Output {
    let mut command = Command::new(BIN);
    command
        .args(arguments)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PASSWORD", PASSWORD)
        .env("NEHA_LOG", "off")
        .env_remove("NEHA_TARGET");
    clear_server_env(&mut command);
    apply_env(&mut command, extra);
    command.output().unwrap()
}

fn initialize_target(target: &PgTarget, credential: &Path) {
    let output = cli(credential, &["migrate-schema", "--expand"], &target.env());
    assert_success(&output);
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed\nstdout:\n{}\nstderr:\n{}",
        stdout(output),
        stderr(output)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dry_run_writes_nothing_and_a_running_space_is_refused() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let before = fs::read(&database).unwrap();
    let dry = migrate(&target, &seed.root, true, false, &[]);
    assert_success(&dry);
    assert_eq!(fs::read(&database).unwrap(), before);
    assert!(!seed.root.join("state").join("postgres-space-id").exists());
    assert!(seed.root.join("space.lock").is_file());
    assert!(!target.initialized().await);
    let mut source = open_sqlite(&database).await;
    sqlx::query("CREATE TABLE future_table (id INTEGER)")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();
    let unknown = migrate(&target, &seed.root, true, false, &[]);
    assert!(!unknown.status.success());
    assert!(stderr(&unknown).contains("unknown table future_table"));
    let mut source = open_sqlite(&database).await;
    sqlx::query("DROP TABLE future_table")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();

    let mut server = Server::start(&seed.root, false, &[]);
    let refused = migrate(&target, &seed.root, false, false, &[]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("stop the Space first"),
        "{refused:?}"
    );
    assert!(!target.initialized().await);
    server.stop();
    target.cleanup().await;
}

/// A stopped Host 13 SQLite Host has neither the Space invitation recipient
/// columns nor their partial index, nor the Host 15 compute pool column.
/// `neha migrate-db` must accept the H-2 source, copy its rows, and let the
/// fresh PostgreSQL target supply the added columns as `NULL` / `'default'`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn previous_host_sqlite_migrates_missing_space_invitation_target_columns() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let host = HostStore::open(&root).await.unwrap();
    let owner = host
        .create_account(
            "previous@example.com",
            "Previous",
            &neha_host::test_support::password_hash(PASSWORD),
            true,
            1,
        )
        .await
        .unwrap();
    let space_id = Id::new();
    host.insert_space(space_id, "previous", "Previous", owner.id)
        .await
        .unwrap();
    host.activate_space(space_id).await.unwrap();
    host.ensure_space_member(space_id, owner.id, "owner")
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(space_id.to_string()), space_id).await;
    drop(host);

    // Rewind the stopped SQLite Host DB to its previous v13 shape: the two
    // recipient-targeting columns and their partial index did not exist.
    {
        let mut source = open_sqlite(&root.join("host").join("host.db")).await;
        sqlx::query(
            "INSERT INTO space_invitations \
             (id, token_hash, space_id, created_by, created_at, expires_at) \
             VALUES ('previous-invitation', ?, ?, ?, 1, 2)",
        )
        .bind([10_u8; 32].as_slice())
        .bind(space_id.to_string())
        .bind(owner.id.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        for statement in [
            "DROP INDEX IF EXISTS space_invitations_recipient",
            "ALTER TABLE space_invitations DROP COLUMN recipient_identifier",
            "ALTER TABLE space_invitations DROP COLUMN declined_at",
            "ALTER TABLE host_spaces DROP COLUMN compute_pool",
        ] {
            sqlx::query(statement).execute(&mut source).await.unwrap();
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            HOST_SCHEMA_VERSION - 2
        )))
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
    }

    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);
    let host_version: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(host_version, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
    let invitation: (Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT recipient_identifier, declined_at FROM space_invitations \
         WHERE id = 'previous-invitation'",
    )
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(
        invitation,
        (None, None),
        "the target supplies the added invitation columns as NULL"
    );
    let compute_pool: String =
        sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
            .bind(space_id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(
        compute_pool, "default",
        "the target supplies the added compute pool column as its default"
    );

    target.cleanup().await;
}

/// A stopped Host 14 SQLite Host predates only the Host 15 compute pool
/// column. `neha migrate-db` must accept the H-1 source and let the fresh
/// PostgreSQL target default the column to the single `"default"` pool.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn previous_host_sqlite_migrates_missing_compute_pool_column() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let host = HostStore::open(&root).await.unwrap();
    let owner = host
        .create_account(
            "previous-pool@example.com",
            "Previous Pool",
            &neha_host::test_support::password_hash(PASSWORD),
            true,
            1,
        )
        .await
        .unwrap();
    let space_id = Id::new();
    host.insert_space(space_id, "previous-pool", "Previous Pool", owner.id)
        .await
        .unwrap();
    host.activate_space(space_id).await.unwrap();
    host.ensure_space_member(space_id, owner.id, "owner")
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(space_id.to_string()), space_id).await;
    drop(host);

    {
        let mut source = open_sqlite(&root.join("host").join("host.db")).await;
        sqlx::query("ALTER TABLE host_spaces DROP COLUMN compute_pool")
            .execute(&mut source)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            HOST_SCHEMA_VERSION - 1
        )))
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
    }

    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);
    let host_version: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(host_version, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
    let compute_pool: String =
        sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
            .bind(space_id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(compute_pool, "default");
    target.cleanup().await;
}

/// A Host 15 source carries each Space's compute pool, and the migration copies
/// it faithfully into the PostgreSQL target.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_compute_pool_copies_faithfully_into_postgres() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let host = HostStore::open(&root).await.unwrap();
    let owner = host
        .create_account(
            "pool-copy@example.com",
            "Pool Copy",
            &neha_host::test_support::password_hash(PASSWORD),
            true,
            1,
        )
        .await
        .unwrap();
    let space_id = Id::new();
    host.insert_space_in_pool(space_id, "pool-copy", "Pool Copy", owner.id, "pool-a")
        .await
        .unwrap();
    host.activate_space(space_id).await.unwrap();
    host.ensure_space_member(space_id, owner.id, "owner")
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(space_id.to_string()), space_id).await;
    drop(host);

    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);
    let compute_pool: String =
        sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
            .bind(space_id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(compute_pool, "pool-a");
    target.cleanup().await;
}

/// A source row whose compute pool does not satisfy
/// `[a-z0-9][a-z0-9-]{0,31}` fails closed before the target is initialized.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invalid_host_compute_pool_refuses_migration_before_writing() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let host = HostStore::open(&root).await.unwrap();
    let owner = host
        .create_account(
            "bad-pool@example.com",
            "Bad Pool",
            &neha_host::test_support::password_hash(PASSWORD),
            true,
            1,
        )
        .await
        .unwrap();
    let space_id = Id::new();
    host.insert_space(space_id, "bad-pool", "Bad Pool", owner.id)
        .await
        .unwrap();
    host.activate_space(space_id).await.unwrap();
    host.ensure_space_member(space_id, owner.id, "owner")
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(space_id.to_string()), space_id).await;
    drop(host);
    {
        let mut source = open_sqlite(&root.join("host").join("host.db")).await;
        sqlx::query("UPDATE host_spaces SET compute_pool = 'Bad Pool'")
            .execute(&mut source)
            .await
            .unwrap();
        source.close().await.unwrap();
    }

    for dry_run in [true, false] {
        let refused = migrate(&target, &root, dry_run, false, &[]);
        assert!(
            !refused.status.success(),
            "an invalid compute pool name was accepted (dry_run={dry_run})"
        );
        assert!(
            stderr(&refused).contains("invalid compute pool name"),
            "dry_run={dry_run}: {}",
            stderr(&refused)
        );
    }
    assert!(
        !target.initialized().await,
        "a refused compute pool source initialized the target"
    );
    target.cleanup().await;
}

async fn seed_host_deployment_with_space(root: &Path, email: &str, address: &str) -> Id {
    let host = HostStore::open(root).await.unwrap();
    let owner = host
        .create_account(
            email,
            "Owner",
            &neha_host::test_support::password_hash(PASSWORD),
            true,
            1,
        )
        .await
        .unwrap();
    let space_id = Id::new();
    host.insert_space(space_id, address, "Space", owner.id)
        .await
        .unwrap();
    host.activate_space(space_id).await.unwrap();
    host.ensure_space_member(space_id, owner.id, "owner")
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(space_id.to_string()), space_id).await;
    drop(host);
    space_id
}

/// An expanded Host 14/14 target with every Host 15 and Space 46 object
/// present accepts a Host 14 + Space 45 source and keeps both physical
/// versions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expanded_host_fourteen_target_accepts_host_fourteen_and_space_forty_five_sources() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let space_id = seed_host_deployment_with_space(&root, "h14@example.com", "h14").await;
    {
        let mut source = open_sqlite(&root.join("host").join("host.db")).await;
        sqlx::query("ALTER TABLE host_spaces DROP COLUMN compute_pool")
            .execute(&mut source)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            HOST_SCHEMA_VERSION - 1
        )))
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
    }
    {
        let mut source = open_sqlite(
            &root
                .join("spaces")
                .join(space_id.to_string())
                .join("db")
                .join(neha_space::SPACE_DATABASE_FILE),
        )
        .await;
        for statement in [
            "PRAGMA user_version = 45",
            "UPDATE meta SET value = '45' WHERE key = 'min_reader_version'",
        ] {
            sqlx::query(statement).execute(&mut source).await.unwrap();
        }
        source.close().await.unwrap();
    }
    initialize_target(&target, &directory.path().join("credential.json"));
    sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
        .bind(HOST_SCHEMA_VERSION - 1)
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
        .bind(neha_space::SCHEMA_VERSION - 1)
        .execute(&target.admin)
        .await
        .unwrap();

    assert_success(&migrate(&target, &root, true, false, &[]));
    assert_success(&migrate(&target, &root, false, false, &[]));
    let host: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(host, (HOST_SCHEMA_VERSION - 1, HOST_SCHEMA_VERSION - 1));
    let space: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(
        space,
        (
            neha_space::SCHEMA_VERSION - 1,
            neha_space::SCHEMA_VERSION - 1
        )
    );
    let compute_pool: String =
        sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
            .bind(space_id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(compute_pool, "default");
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
        .bind(*space_id.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert!(events > 0, "the expanded target received the Space record");
    target.cleanup().await;
}

/// An expanded Host 13/13 target with every Host 14/15 and Space 46 object
/// present accepts a Host 13 + Space 46 source and keeps both physical
/// versions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expanded_host_thirteen_target_accepts_host_thirteen_and_space_forty_six_sources() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let space_id = seed_host_deployment_with_space(&root, "h13@example.com", "h13").await;
    {
        let mut source = open_sqlite(&root.join("host").join("host.db")).await;
        for statement in [
            "DROP INDEX IF EXISTS space_invitations_recipient",
            "ALTER TABLE space_invitations DROP COLUMN recipient_identifier",
            "ALTER TABLE space_invitations DROP COLUMN declined_at",
            "ALTER TABLE host_spaces DROP COLUMN compute_pool",
        ] {
            sqlx::query(statement).execute(&mut source).await.unwrap();
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA user_version = {}",
            HOST_SCHEMA_VERSION - 2
        )))
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
    }
    initialize_target(&target, &directory.path().join("credential.json"));
    sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
        .bind(HOST_SCHEMA_VERSION - 2)
        .execute(&target.admin)
        .await
        .unwrap();

    assert_success(&migrate(&target, &root, true, false, &[]));
    assert_success(&migrate(&target, &root, false, false, &[]));
    let host: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(host, (HOST_SCHEMA_VERSION - 2, HOST_SCHEMA_VERSION - 2));
    let space: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(
        space,
        (neha_space::SCHEMA_VERSION, neha_space::SCHEMA_VERSION)
    );
    let compute_pool: String =
        sqlx::query_scalar("SELECT compute_pool FROM host_spaces WHERE id = $1")
            .bind(space_id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(compute_pool, "default");
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE space_id = $1")
        .bind(*space_id.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert!(events > 0, "the expanded target received the Space record");
    target.cleanup().await;
}

/// A stopped pre-#731 v12 SQLite Host DB has no Hosted Compute ledger and no
/// billing columns on its older tables. `neha migrate-db` must read it and let
/// the fresh target fill the added `NOT NULL DEFAULT 0` columns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_hosted_compute_v12_host_source_migrates_with_billing_defaults() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let fixture_space = seed_space(&directory.path().join("fixture"), Id::new()).await;
    let host = HostStore::open(&root).await.unwrap();
    let owner = host
        .create_account(
            "pre-compute@example.com",
            "Pre Compute",
            &fixture_space.password_hash,
            true,
            1,
        )
        .await
        .unwrap();
    let space_id = Id::new();
    host.insert_space(space_id, "pre-compute", "Pre Compute", owner.id)
        .await
        .unwrap();
    host.activate_space(space_id).await.unwrap();
    host.ensure_space_member(space_id, owner.id, "owner")
        .await
        .unwrap();
    host.grant_space_credit(space_id, 5_000_000, Some("seed"), owner.id)
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(space_id.to_string()), space_id).await;
    drop(host);

    // Rewind the stopped SQLite Host DB to its pre-#731 v12 shape: the table
    // that logs Hosted Compute slices did not exist, and the older billing
    // tables had no compute columns.
    {
        let mut source = open_sqlite(&root.join("host").join("host.db")).await;
        sqlx::query("DROP TABLE IF EXISTS host_deployment_compute_usage")
            .execute(&mut source)
            .await
            .unwrap();
        let config_columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_config')")
                .fetch_all(&mut source)
                .await
                .unwrap();
        for column in [
            "hosted_compute_rate_micro_usd_per_hour",
            "hosted_compute_paused",
            "hosted_compute_rate_configured",
        ] {
            if config_columns.iter().any(|present| present == column) {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE host_deployment_config DROP COLUMN {column}"
                )))
                .execute(&mut source)
                .await
                .unwrap();
            }
        }
        let credit_columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('host_space_credits')")
                .fetch_all(&mut source)
                .await
                .unwrap();
        if credit_columns
            .iter()
            .any(|present| present == "compute_spent_micro_usd")
        {
            sqlx::query("ALTER TABLE host_space_credits DROP COLUMN compute_spent_micro_usd")
                .execute(&mut source)
                .await
                .unwrap();
        }
        // One row written before the new columns existed proves the target
        // fills them with defaults rather than losing the row.
        sqlx::query(
            "INSERT OR REPLACE INTO host_deployment_config \
             (config_key, managed_models_paused, default_initial_credit_micro_usd, \
              default_model_id, registration_mode, default_space_quota, updated_at) \
             VALUES ('default', 1, 2000000, NULL, 'invite_only', 2, 1)",
        )
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
    }

    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);
    assert!(
        stdout(&migrated).contains("Host tables:"),
        "{}",
        stdout(&migrated)
    );

    let (paused, initial_credit, registration_mode, rate, compute_paused, configured): (
        i64,
        i64,
        Option<String>,
        i64,
        i64,
        i64,
    ) = sqlx::query_as(
        "SELECT managed_models_paused, default_initial_credit_micro_usd, registration_mode, \
                hosted_compute_rate_micro_usd_per_hour, hosted_compute_paused, \
                hosted_compute_rate_configured \
         FROM host_deployment_config WHERE config_key = 'default'",
    )
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(paused, 1, "the pre-compute configuration row is copied");
    assert_eq!(initial_credit, 2_000_000);
    assert_eq!(registration_mode.as_deref(), Some("invite_only"));
    assert_eq!(rate, 0, "the added rate defaults to Free");
    assert_eq!(compute_paused, 0);
    assert_eq!(configured, 0, "an absent rate is not an explicit choice");

    let (granted, spent, compute_spent): (i64, i64, i64) = sqlx::query_as(
        "SELECT granted_micro_usd, spent_micro_usd, compute_spent_micro_usd \
         FROM host_space_credits WHERE space_id = $1",
    )
    .bind(space_id.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!((granted, spent, compute_spent), (5_000_000, 0, 0));

    let compute_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM host_deployment_compute_usage")
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(compute_rows, 0, "the target starts an empty compute ledger");

    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_forty_five_source_skips_retired_identity_tables_and_copies_v38_data() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let last = append_rich_migration_corpus(&seed).await;
    // Start and stop the real Space server once so SQLite materializes and
    // certifies `space_entities` and every projection table up to `last`.
    Server::start(&seed.root, false, &[]).stop();
    let run = Id::new();
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let mut source = open_sqlite(&database).await;
    // Plant rows in v38 auxiliary tables AND re-create the 6 retired v38 Space
    // identity tables with rows, simulating a stopped v38 SQLite Space.
    sqlx::query(
        "INSERT INTO run_reasoning \
         (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
         VALUES (?, 1, 'v38 thought', 'v38 thought', 11, 0, 0)",
    )
    .bind(run.to_string())
    .execute(&mut source)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO run_metadata (run, model_name, thinking_level) VALUES (?, 'v38-model', 'high')",
    )
    .bind(run.to_string())
    .execute(&mut source)
    .await
    .unwrap();
    for statement in [
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL, passkey_id BLOB)",
        "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) VALUES ('s-1', x'01', 'acc', 'browser', '', 1, 1, NULL)",
        "CREATE TABLE device_logins (device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL, poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, tries INTEGER NOT NULL, owner TEXT, command TEXT, denied_at INTEGER)",
        "INSERT INTO device_logins (device_id, code_hash, poll_hash, token_hash, client, source, created_at, expires_at, tries) VALUES ('d-1', x'02', x'03', x'04', 'cli', '', 1, 2, 0)",
        "CREATE TABLE invitations (id TEXT PRIMARY KEY, secret_hash BLOB NOT NULL UNIQUE, created_by TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, claimed_by TEXT, label TEXT NOT NULL DEFAULT '')",
        "INSERT INTO invitations (id, secret_hash, created_by, created_at, expires_at) VALUES ('inv-1', x'05', 'acc', 1, 2)",
        "CREATE TABLE invitation_notices (command_id TEXT PRIMARY KEY, event_command TEXT NOT NULL, author TEXT NOT NULL, created_at INTEGER NOT NULL)",
        "INSERT INTO invitation_notices (command_id, event_command, author, created_at) VALUES ('cmd-1', 'evt-1', 'acc', 1)",
        "CREATE TABLE authenticators (account_id TEXT PRIMARY KEY, sealed BLOB NOT NULL, confirmed INTEGER NOT NULL, last_step INTEGER NOT NULL DEFAULT -1, created_at INTEGER NOT NULL)",
        "INSERT INTO authenticators (account_id, sealed, confirmed, last_step, created_at) VALUES ('acc', x'06', 1, 0, 1)",
        "CREATE TABLE passkeys (credential_id BLOB PRIMARY KEY, account_id TEXT NOT NULL, passkey TEXT NOT NULL, created_at INTEGER NOT NULL, name TEXT)",
        "INSERT INTO passkeys (credential_id, account_id, passkey, created_at, name) VALUES (x'07', 'acc', '{}', 1, 'Key')",
        "PRAGMA user_version = 45",
        "UPDATE meta SET value = '45' WHERE key = 'min_reader_version'",
    ] {
        sqlx::query(statement).execute(&mut source).await.unwrap();
    }
    source.close().await.unwrap();

    let dry = migrate(&target, &seed.root, true, false, &[]);
    assert_success(&dry);
    let dry_report = stdout(&dry);
    for retired in [
        "sessions",
        "device_logins",
        "invitations",
        "invitation_notices",
        "authenticators",
        "passkeys",
    ] {
        assert!(
            dry_report.contains(&format!("{retired}: skipped (1 source rows)")),
            "dry-run missing skipped count for {retired}: {dry_report}"
        );
    }

    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(report.contains("run_reasoning: 1 -> 1"), "{report}");
    assert!(report.contains("run_metadata: 1 -> 1"), "{report}");
    assert!(
        report.contains("compute_usage_records: 0 -> 0"),
        "a migrated source starts the compute ledger empty: {report}"
    );
    for retired in [
        "sessions",
        "device_logins",
        "invitations",
        "invitation_notices",
        "authenticators",
        "passkeys",
    ] {
        assert!(
            report.contains(&format!("{retired}: skipped (1 source rows")),
            "migration report missing skipped {retired}: {report}"
        );
    }
    for table in V37_TABLES.iter().copied().chain(V38_PROJECTION_TABLES) {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
        )))
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert!(count > 0, "trusted v43 source left {table} empty");
        assert!(
            report.contains(&format!("{table}: {count} -> {count}")),
            "trusted v43 source should copy {table} directly rather than rebuild: {report}"
        );
    }
    assert!(
        report.contains("background_processes: 0 -> 0"),
        "a v45 source has no background process rows yet: {report}"
    );
    assert!(
        report.contains("computer_workspace_archives: 0 -> 0"),
        "a v45 source has no archive rows yet: {report}"
    );
    assert!(
        report.matches("checksum:").count()
            >= V37_TABLES.len()
                + V38_TABLES.len()
                + V38_PROJECTION_TABLES.len()
                + V40_TABLES.len()
                + V44_TABLES.len()
                + V45_TABLES.len(),
        "{report}"
    );
    let compute_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM compute_usage_records WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(compute_rows, 0);
    for table in RETIRED_V39_TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&target.admin)
            .await
            .unwrap();
        assert!(
            !present,
            "a fresh PostgreSQL target must not create retired {table}"
        );
    }
    let marker: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(marker, last.to_string());
    assert_success(&migrate(&target, &seed.root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pre_contract_target_with_retired_identity_rows_fails_closed() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    initialize_target(&target, &directory.path().join("credential.json"));
    sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE sessions \
         (space_id UUID NOT NULL, id TEXT NOT NULL, token_hash BYTEA NOT NULL, \
          account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
          created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA, \
          PRIMARY KEY(space_id, id));\n\
         ALTER TABLE sessions OWNER TO {};\n\
         ALTER TABLE sessions ENABLE ROW LEVEL SECURITY;\n\
         ALTER TABLE sessions FORCE ROW LEVEL SECURITY;\n\
         CREATE POLICY neha_space_isolation ON sessions \
         USING (space_id = neha_current_space_id()) \
         WITH CHECK (space_id = neha_current_space_id());\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON sessions TO {};\n",
        target.owner, target.role
    )))
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions \
         (space_id, id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES ($1, 'stale', $2, 'acc', 'browser', '', 1, 1)",
    )
    .bind(*seed.space.as_uuid())
    .bind([1_u8; 32].as_slice())
    .execute(&target.admin)
    .await
    .unwrap();

    let refused = migrate(&target, &seed.root, false, false, &[]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("already contains Neha data"),
        "{}",
        stderr(&refused)
    );
    let refused_resume = migrate(&target, &seed.root, false, true, &[]);
    assert!(!refused_resume.status.success());
    assert!(
        stderr(&refused_resume).contains("sessions is not empty"),
        "{}",
        stderr(&refused_resume)
    );
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_thirty_seven_source_is_refused_before_any_target_write() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let mut source = open_sqlite(&database).await;
    sqlx::query("PRAGMA user_version = 37")
        .execute(&mut source)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '37' WHERE key = 'min_reader_version'")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();

    let refused = migrate(&target, &seed.root, false, false, &[]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains(&format!(
            "is not the supported baseline {} or {}",
            neha_space::SCHEMA_VERSION - 1,
            neha_space::SCHEMA_VERSION
        )),
        "{}",
        stderr(&refused)
    );
    assert!(
        !target.initialized().await,
        "a refused source initialized the target"
    );
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expanded_v45_target_keeps_matching_minimum_reader_versions() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    initialize_target(&target, &directory.path().join("credential.json"));
    sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
        .execute(&target.admin)
        .await
        .unwrap();

    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    let host: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(host, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
    let minimum: String = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
    )
    .bind(*seed.space.as_uuid())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(minimum, "45");
    assert_success(&migrate(&target, &seed.root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expanded_v45_target_accepts_archiving_and_archived_rows() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    initialize_target(&target, &directory.path().join("credential.json"));
    sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
        .execute(&target.admin)
        .await
        .unwrap();
    // A source with only an archived row schedules no wakeup. An expanded
    // 45/45 target already preserves archive wakeups during the v45 to v46
    // rolling upgrade, so archiving enabled is accepted too.
    let archived_computer = Id::new();
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let mut source = open_sqlite(&database).await;
    sqlx::query(
        "INSERT INTO computer_workspace_archives \
         (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
          object_key, sha256, bytes, updated_at) \
         VALUES (?, 'archived', ?, NULL, 1, ?, ?, ?, ?)",
    )
    .bind(archived_computer.to_string())
    .bind(1_000_i64)
    .bind("spaces/s/workspaces/c/gen-1.tar.gz")
    .bind("digest")
    .bind(64_i64)
    .bind(2_000_i64)
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();

    let env = [(
        "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS".to_owned(),
        "7".to_owned(),
    )];
    assert_success(&migrate(&target, &seed.root, true, false, &env));
    assert_success(&migrate(&target, &seed.root, false, false, &env));
    let version: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(version, (45, 45));
    let minimum: String = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
    )
    .bind(*seed.space.as_uuid())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(minimum, "45");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert!(rows > 0, "the archiving-enabled migration copied events");
    let archived: (String, Option<String>) = sqlx::query_as(
        "SELECT state, object_key FROM computer_workspace_archives \
         WHERE space_id = $1 AND computer_id = $2",
    )
    .bind(*seed.space.as_uuid())
    .bind(archived_computer.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(
        archived,
        (
            "archived".to_owned(),
            Some("spaces/s/workspaces/c/gen-1.tar.gz".to_owned())
        )
    );
    let wakeups: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_next_wakeups WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(wakeups, 0, "an archived-only source schedules no wakeup");
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_expanded_v45_target_writes_archive_wakeups_for_live_rows() {
    let day = 86_400_000_000_i64;
    for state in ["active", "archiving", "restoring"] {
        let Some(target) = PgTarget::new().await else {
            eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let computer = Id::new();
        let now = Timestamp::now().as_microseconds();
        let last_awake_at = now - 8 * day;
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let mut source = open_sqlite(&database).await;
        sqlx::query(
            "INSERT INTO computer_workspace_archives \
             (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
              object_key, sha256, bytes, updated_at) \
             VALUES (?, ?, ?, NULL, 1, ?, NULL, NULL, ?)",
        )
        .bind(computer.to_string())
        .bind(state)
        .bind(last_awake_at)
        .bind("spaces/s/workspaces/c/gen-1-nonce.tar.gz")
        .bind(now)
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();
        initialize_target(&target, &directory.path().join("credential.json"));
        sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
            .execute(&target.admin)
            .await
            .unwrap();

        let env = [(
            "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS".to_owned(),
            "7".to_owned(),
        )];
        assert_success(&migrate(&target, &seed.root, true, false, &env));
        let before_pg: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_success(&migrate(&target, &seed.root, false, false, &env));
        let after_pg: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        let version: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(version, (45, 45));
        let next_due: i64 =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        if state == "active" {
            assert_eq!(
                next_due,
                last_awake_at + 7 * day,
                "an active row keeps its archive deadline on an expanded 45/45 target"
            );
        } else {
            assert!(
                next_due >= before_pg + 60_000_000 && next_due <= after_pg + 60_000_000,
                "state {state}: the resume deadline {next_due} must be anchored to migration time \
                 [{before_pg}, {after_pg}]"
            );
        }
        let copied: (String, i64) = sqlx::query_as(
            "SELECT state, last_awake_at FROM computer_workspace_archives \
             WHERE space_id = $1 AND computer_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(computer.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(copied, (state.to_owned(), last_awake_at));
        target.cleanup().await;
    }
}

async fn assert_unsupported_target_matrix_refused(case: &str) {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;

    initialize_target(&target, &directory.path().join("credential.json"));
    match case {
        "host9" => {
            sqlx::query("UPDATE host_schema SET version = 9, min_reader_version = 9")
                .execute(&target.admin)
                .await
                .unwrap();
        }
        "v37-target" => {
            sqlx::query("UPDATE neha_schema SET version = 37, min_reader_version = 37")
                .execute(&target.admin)
                .await
                .unwrap();
        }
        "minimum-null" => {
            sqlx::query("UPDATE neha_schema SET min_reader_version = NULL")
                .execute(&target.admin)
                .await
                .unwrap();
        }
        "missing-v37" => {
            sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
                .execute(&target.admin)
                .await
                .unwrap();
            for table in V37_TABLES {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP TABLE IF EXISTS {table} CASCADE"
                )))
                .execute(&target.admin)
                .await
                .unwrap();
            }
        }
        "missing-v38" => {
            sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
                .execute(&target.admin)
                .await
                .unwrap();
            for table in V38_TABLES {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP TABLE IF EXISTS {table} CASCADE"
                )))
                .execute(&target.admin)
                .await
                .unwrap();
            }
        }
        "missing-v40" => {
            sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
                .execute(&target.admin)
                .await
                .unwrap();
            for table in V40_TABLES {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP TABLE IF EXISTS {table} CASCADE"
                )))
                .execute(&target.admin)
                .await
                .unwrap();
            }
        }
        "missing-v44" => {
            sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
                .execute(&target.admin)
                .await
                .unwrap();
            for table in V44_TABLES {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP TABLE IF EXISTS {table} CASCADE"
                )))
                .execute(&target.admin)
                .await
                .unwrap();
            }
        }
        "missing-v45" => {
            sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
                .execute(&target.admin)
                .await
                .unwrap();
            for table in V45_TABLES {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP TABLE IF EXISTS {table} CASCADE"
                )))
                .execute(&target.admin)
                .await
                .unwrap();
            }
        }
        "missing-v46" => {
            sqlx::query("UPDATE neha_schema SET version = 45, min_reader_version = 45")
                .execute(&target.admin)
                .await
                .unwrap();
            sqlx::query("DROP INDEX cluster_nodes_compute_pool")
                .execute(&target.admin)
                .await
                .unwrap();
            sqlx::query("ALTER TABLE cluster_nodes DROP COLUMN compute_pool")
                .execute(&target.admin)
                .await
                .unwrap();
        }
        "missing-v14" => {
            sqlx::query("DROP INDEX space_invitations_recipient")
                .execute(&target.admin)
                .await
                .unwrap();
            sqlx::query("ALTER TABLE space_invitations DROP COLUMN declined_at")
                .execute(&target.admin)
                .await
                .unwrap();
        }
        "missing-v15" => {
            sqlx::query("ALTER TABLE host_spaces DROP COLUMN compute_pool")
                .execute(&target.admin)
                .await
                .unwrap();
        }
        "stale-minimum" => {
            sqlx::query("UPDATE neha_schema SET min_reader_version = 39")
                .execute(&target.admin)
                .await
                .unwrap();
        }
        other => panic!("unknown target matrix case {other}"),
    }

    for dry_run in [true, false] {
        let refused = migrate(&target, &seed.root, dry_run, false, &[]);
        assert!(
            !refused.status.success(),
            "{case} accepted dry_run={dry_run}"
        );
        assert!(
            stderr(&refused).contains("unsupported PostgreSQL target schema"),
            "{case}: {}",
            stderr(&refused)
        );
    }
    for table in ["events", "accounts", "host_accounts"] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(count, 0, "{case} migrated rows into {table}");
    }
    target.cleanup().await;
}

macro_rules! unsupported_target_matrix_test {
    ($name:ident, $case:literal) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $name() {
            assert_unsupported_target_matrix_refused($case).await;
        }
    };
}

unsupported_target_matrix_test!(
    unsupported_target_matrix_host9_is_refused_before_any_rows_migrate,
    "host9"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_v37_target_is_refused_before_any_rows_migrate,
    "v37-target"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_minimum_null_is_refused_before_any_rows_migrate,
    "minimum-null"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v37_is_refused_before_any_rows_migrate,
    "missing-v37"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v38_is_refused_before_any_rows_migrate,
    "missing-v38"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v40_is_refused_before_any_rows_migrate,
    "missing-v40"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v44_is_refused_before_any_rows_migrate,
    "missing-v44"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v45_is_refused_before_any_rows_migrate,
    "missing-v45"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v46_is_refused_before_any_rows_migrate,
    "missing-v46"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v14_is_refused_before_any_rows_migrate,
    "missing-v14"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_missing_v15_is_refused_before_any_rows_migrate,
    "missing-v15"
);
unsupported_target_matrix_test!(
    unsupported_target_matrix_stale_minimum_is_refused_before_any_rows_migrate,
    "stale-minimum"
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_thirty_eight_source_copies_reasoning_and_metadata() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let run = Id::new();
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let mut source = open_sqlite(&database).await;
    sqlx::query(
        "INSERT INTO run_reasoning \
         (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
         VALUES (?, 1, 'Consider the evidence.', 'Consider the evidence.', 21, 17, 0)",
    )
    .bind(run.to_string())
    .execute(&mut source)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO run_reasoning \
         (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
         VALUES (?, 2, NULL, 'Hidden', 0, 0, 1)",
    )
    .bind(run.to_string())
    .execute(&mut source)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO run_metadata (run, model_name, thinking_level) VALUES (?, 'model', 'high')",
    )
    .bind(run.to_string())
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();

    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(report.contains("run_reasoning: 2 -> 2"), "{report}");
    assert!(report.contains("run_metadata: 1 -> 1"), "{report}");
    assert!(
        report.matches("checksum:").count() >= V38_TABLES.len(),
        "{report}"
    );
    let stored: (Option<String>, String, i32, i64, i32) = sqlx::query_as(
        "SELECT text, preview, text_bytes, omitted_bytes, redacted FROM run_reasoning \
         WHERE space_id = $1 AND run = $2 AND step = 1",
    )
    .bind(*seed.space.as_uuid())
    .bind(run.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(
        stored,
        (
            Some("Consider the evidence.".to_owned()),
            "Consider the evidence.".to_owned(),
            21,
            17,
            0
        )
    );
    let hidden: (Option<String>, i32) = sqlx::query_as(
        "SELECT text, redacted FROM run_reasoning \
         WHERE space_id = $1 AND run = $2 AND step = 2",
    )
    .bind(*seed.space.as_uuid())
    .bind(run.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(hidden, (None, 1));
    let metadata: (String, String) = sqlx::query_as(
        "SELECT model_name, thinking_level FROM run_metadata WHERE space_id = $1 AND run = $2",
    )
    .bind(*seed.space.as_uuid())
    .bind(run.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(metadata, ("model".to_owned(), "high".to_owned()));
    assert_success(&migrate(&target, &seed.root, true, false, &[]));

    sqlx::query("UPDATE run_reasoning SET text = 'Tampered' WHERE space_id = $1 AND step = 1")
        .bind(*seed.space.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
    let refused = migrate(&target, &seed.root, true, false, &[]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("run_reasoning checksum differs"),
        "{}",
        stderr(&refused)
    );
    sqlx::query(
        "UPDATE run_reasoning SET text = 'Consider the evidence.' WHERE space_id = $1 AND step = 1",
    )
    .bind(*seed.space.as_uuid())
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query("UPDATE run_metadata SET model_name = 'tampered' WHERE space_id = $1")
        .bind(*seed.space.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
    let refused = migrate(&target, &seed.root, true, false, &[]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("run_metadata checksum differs"),
        "{}",
        stderr(&refused)
    );
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn untrusted_v38_sources_rebuild_projections_but_copy_auxiliary_rows() {
    for case in ["missing", "stale", "ahead", "bad_dto"] {
        let Some(target) = PgTarget::new().await else {
            eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let sentinel = Id::new();
        let run = Id::new();
        let mut source = open_sqlite(&database).await;
        sqlx::query(
            "INSERT INTO run_reasoning \
             (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
             VALUES (?, 1, 'Kept reasoning', 'Kept reasoning', 14, 0, 0)",
        )
        .bind(run.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_metadata (run, model_name, thinking_level) \
             VALUES (?, 'kept-model', NULL)",
        )
        .bind(run.to_string())
        .execute(&mut source)
        .await
        .unwrap();
        let payload = if case == "bad_dto" {
            "{".to_owned()
        } else {
            json!({"entity":"user","id":sentinel}).to_string()
        };
        sqlx::query(
            "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ('user', ?, 1, ?, 1)",
        )
        .bind(sentinel.to_string())
        .bind(payload)
        .execute(&mut source)
        .await
        .unwrap();
        let marker = match case {
            "missing" => None,
            "stale" => Some("0"),
            "ahead" => Some("99"),
            "bad_dto" => Some("1"),
            _ => unreachable!(),
        };
        if let Some(marker) = marker {
            sqlx::query(
                "INSERT INTO meta (key, value) VALUES ('projection_seq', ?) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(marker)
            .execute(&mut source)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO meta (key, value) VALUES \
             ('hot_state_manifest_version', '1'), ('max_authority_kind_version', '36') \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();

        let migrated = migrate(&target, &seed.root, false, false, &[]);
        assert_success(&migrated);
        let sentinel_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_entities WHERE space_id = $1 AND entity_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(sentinel.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(sentinel_rows, 0, "{case} copied an untrusted cache row");
        let entities: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM space_entities WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(entities, 2, "{case} did not rebuild the authoritative user");
        let reasoning: String = sqlx::query_scalar(
            "SELECT text FROM run_reasoning WHERE space_id = $1 AND run = $2 AND step = 1",
        )
        .bind(*seed.space.as_uuid())
        .bind(run.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            reasoning, "Kept reasoning",
            "{case} lost auxiliary reasoning"
        );
        let model: String = sqlx::query_scalar(
            "SELECT model_name FROM run_metadata WHERE space_id = $1 AND run = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(run.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(model, "kept-model", "{case} lost Run metadata");
        let marker: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'",
        )
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(marker, "1", "{case}");
        target.cleanup().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_old_v38_source_without_additive_projections_rebuilds_every_table() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let last = append_rich_migration_corpus(&seed).await;
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let mut source = open_sqlite(&database).await;
    // A schema 38 source written before the additive projection tables existed
    // has the older manifest and none of their rows at all.
    sqlx::query("DROP TABLE proj_file_scopes")
        .execute(&mut source)
        .await
        .unwrap();
    sqlx::query("DROP TABLE proj_message_cursors")
        .execute(&mut source)
        .await
        .unwrap();
    sqlx::query("UPDATE meta SET value = '2' WHERE key = 'hot_state_manifest_version'")
        .execute(&mut source)
        .await
        .unwrap();
    source.close().await.unwrap();

    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(report.contains("proj_file_scopes: 0 -> 1"), "{report}");
    assert!(report.contains("proj_message_cursors: 0 -> "), "{report}");
    assert!(report.contains("proj_files: 0 -> 1"), "{report}");

    let scoped: (String, String) =
        sqlx::query_as("SELECT chat_id, name FROM proj_file_scopes WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(scoped.1, "Grüße.csv");
    let files: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM proj_files WHERE space_id = $1")
        .bind(*seed.space.as_uuid())
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(files, 1, "the rebuilt download projection lost its File");
    let cursors: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM proj_message_cursors WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert!(cursors > 0, "the rebuilt cursor log lost its Messages");
    let marker: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(marker, last.to_string());
    let manifest: String = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
    )
    .bind(*seed.space.as_uuid())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(manifest.as_str(), manifest_version());
    assert_success(&migrate(&target, &seed.root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_v38_source_without_file_scopes_reads_dry_runs_and_migrates() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("home");
    let home = Home::open(&root).unwrap();
    let space = Id::new();
    let store = Arc::new(
        Store::open_with_space(&home, Some(&space.to_string()))
            .await
            .unwrap(),
    );
    Arc::try_unwrap(store)
        .ok()
        .expect("the empty fixture is no longer shared")
        .close()
        .await
        .unwrap();
    let mut checkpoint = open_sqlite(&home.db_path()).await;
    sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(&mut checkpoint)
        .await
        .unwrap();
    // A schema 38 database from a build before the File-scope table has no
    // table and no trust marker at seq0.
    sqlx::query("DROP TABLE proj_file_scopes")
        .execute(&mut checkpoint)
        .await
        .unwrap();
    let markers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM meta WHERE key IN \
         ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
    )
    .fetch_one(&mut checkpoint)
    .await
    .unwrap();
    assert_eq!(markers, 0, "a seq0 fixture has no trust marker");
    checkpoint.close().await.unwrap();

    // Source-only dry run must read the legacy metadata without a table error.
    let dry = migrate(&target, &root, true, false, &[]);
    assert_success(&dry);
    let report = stdout(&dry);
    assert!(report.contains("proj_file_scopes: 0 -> -"), "{report}");
    assert!(
        !report.contains("no such table"),
        "dry run read a missing table: {report}"
    );

    // A real migration rebuilds the target from the empty record and signs
    // the current manifest.
    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(report.contains("space_entities: 0 -> 1"), "{report}");
    assert!(report.contains("proj_files: 0 -> 0"), "{report}");
    assert!(report.contains("proj_file_scopes: 0 -> 0"), "{report}");
    let scoped: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM proj_file_scopes WHERE space_id = $1")
            .bind(*space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(scoped, 0);
    let marker: String =
        sqlx::query_scalar("SELECT value FROM meta WHERE space_id = $1 AND key = 'projection_seq'")
            .bind(*space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(marker, "0");
    let manifest: String = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'hot_state_manifest_version'",
    )
    .bind(*space.as_uuid())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(manifest.as_str(), manifest_version());
    assert_success(&migrate(&target, &root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_checksum_mismatch_rolls_back_the_space_transaction() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let mut source = open_sqlite(&database).await;
    sqlx::query(
        "INSERT INTO run_reasoning \
         (run, step, text, preview, text_bytes, omitted_bytes, redacted) \
         VALUES ('rollback-run', 1, 'reasoning', 'reasoning', 9, 0, 0)",
    )
    .execute(&mut source)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         VALUES ('user', 'user-1', 1, '{}', 1)",
    )
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();
    initialize_target(&target, &directory.path().join("credential.json"));
    sqlx::query(
        "CREATE FUNCTION tamper_entity() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN NEW.data_json = '{\"tampered\":true}'; RETURN NEW; END $$",
    )
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER tamper_entity BEFORE INSERT ON space_entities \
         FOR EACH ROW EXECUTE FUNCTION tamper_entity()",
    )
    .execute(&target.admin)
    .await
    .unwrap();

    let refused = migrate(&target, &seed.root, false, false, &[]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("space_entities checksum differs"),
        "{}",
        stderr(&refused)
    );
    for table in ["events", "accounts", "space_entities", "run_reasoning"] {
        let count: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert_eq!(count, 0, "checksum mismatch left rows in {table}");
    }
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_migrated_space_restarts_with_its_identity_and_auxiliary_data() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(report.contains("projection: match"), "{report}");
    assert!(report.contains("push_subscriptions: 1 -> 1"), "{report}");
    assert!(report.contains("vault_values: 1 -> 1"), "{report}");
    assert!(report.contains("space_secrets: 2 -> 2"), "{report}");
    let host: (i64, i64) = sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(host, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
    let minimum: String = sqlx::query_scalar(
        "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
    )
    .bind(*seed.space.as_uuid())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(minimum, neha_space::SCHEMA_VERSION.to_string());
    assert_eq!(
        fs::read_to_string(seed.root.join("state").join("postgres-space-id"))
            .unwrap()
            .trim(),
        seed.space.to_string()
    );
    let verified = migrate(&target, &seed.root, true, false, &[]);
    assert_success(&verified);
    assert!(
        stdout(&verified).contains("events: 1 -> 1"),
        "{}",
        stdout(&verified)
    );
    assert!(stdout(&verified).contains("Existing target verified"));
    let wakeups: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_next_wakeups WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(wakeups, 0);

    let catalog_role: (bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT rolcanlogin, rolbypassrls, rolsuper, rolcreatedb, rolcreaterole \
         FROM pg_roles WHERE rolname = 'neha_migrate_reader'",
    )
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(catalog_role, (true, false, false, false, false));
    let catalog_select: bool =
        sqlx::query_scalar("SELECT has_table_privilege('neha_migrate_reader', $1, 'SELECT')")
            .bind(format!("{}.space_cursors", target.schema))
            .fetch_one(&target.admin)
            .await
            .unwrap();
    let catalog_insert: bool =
        sqlx::query_scalar("SELECT has_table_privilege('neha_migrate_reader', $1, 'INSERT')")
            .bind(format!("{}.space_cursors", target.schema))
            .fetch_one(&target.admin)
            .await
            .unwrap();
    let catalog_create: bool =
        sqlx::query_scalar("SELECT has_schema_privilege('neha_migrate_reader', $1, 'CREATE')")
            .bind(&target.schema)
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert!(catalog_select);
    assert!(!catalog_insert);
    assert!(!catalog_create);
    let direct_runtime_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_cursors")
        .fetch_one(&target.runtime)
        .await
        .unwrap();
    assert_eq!(direct_runtime_rows, 0);
    let catalog_ids: Vec<Uuid> = sqlx::query_scalar("SELECT space_id FROM space_cursors")
        .fetch_all(&target.catalog)
        .await
        .unwrap();
    assert!(catalog_ids.contains(seed.space.as_uuid()));
    let unknown = Id::new();
    sqlx::query("INSERT INTO space_cursors (space_id, last_seq) VALUES ($1, 7)")
        .bind(*unknown.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();
    let catalog_ids: Vec<Uuid> = sqlx::query_scalar("SELECT space_id FROM space_cursors")
        .fetch_all(&target.catalog)
        .await
        .unwrap();
    assert!(catalog_ids.contains(unknown.as_uuid()));
    let unknown_dry_run = migrate(&target, &seed.root, true, false, &[]);
    assert!(!unknown_dry_run.status.success());
    assert!(stderr(&unknown_dry_run).contains("Space ids absent from the source"));
    let unknown_resume = migrate(&target, &seed.root, false, true, &[]);
    assert!(!unknown_resume.status.success());
    assert!(stderr(&unknown_resume).contains("Space ids absent from the source"));
    sqlx::query("DELETE FROM space_cursors WHERE space_id = $1")
        .bind(*unknown.as_uuid())
        .execute(&target.admin)
        .await
        .unwrap();

    // The migrated Space rows are verified above; the previous HTTP probe
    // required the removed Local login and cannot sign in a migrated Account.
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standing_work_rebuilds_the_next_wakeup() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let due = seed_standing_work(&seed).await;
    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    assert!(stdout(&migrated).contains("space_next_wakeups: 0 -> 1"));
    let next_due: i64 =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(next_due, due.as_microseconds());
    assert_success(&migrate(&target, &seed.root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_ledger_joins_the_migrated_next_wakeup() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let _standing = seed_standing_work(&seed).await;
    let day = 86_400_000_000_i64;
    let now = Timestamp::now().as_microseconds();
    let archive_due = now - 60_000_000;
    let computer = Id::new();
    let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
    let mut source = open_sqlite(&database).await;
    sqlx::query(
        "INSERT INTO computer_workspace_archives \
         (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
          object_key, sha256, bytes, updated_at) \
         VALUES (?, 'active', ?, NULL, 0, NULL, NULL, NULL, ?)",
    )
    .bind(computer.to_string())
    .bind(archive_due - 7 * day)
    .bind(now)
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();

    let migrated = migrate(
        &target,
        &seed.root,
        false,
        false,
        &[(
            "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS".to_owned(),
            "7".to_owned(),
        )],
    );
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(
        report.contains("computer_workspace_archives: 1 -> 1"),
        "{report}"
    );
    let next_due: i64 =
        sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
            .bind(*seed.space.as_uuid())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(
        next_due, archive_due,
        "migration must keep the archive deadline alongside the Standing Work deadline"
    );
    let copied: (String, i64, Option<i64>, i64) = sqlx::query_as(
        "SELECT state, last_awake_at, unassigned_since, archive_generation \
         FROM computer_workspace_archives WHERE space_id = $1 AND computer_id = $2",
    )
    .bind(*seed.space.as_uuid())
    .bind(computer.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(
        copied,
        ("active".to_owned(), archive_due - 7 * day, None, 0)
    );
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn in_flight_archive_resume_is_migrated_even_with_archiving_disabled() {
    for (label, env) in [
        (
            "idle-zero",
            vec![(
                "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS".to_owned(),
                "0".to_owned(),
            )],
        ),
        (
            "always-on",
            vec![
                (
                    "NEHA_WORKSPACE_ARCHIVE_IDLE_DAYS".to_owned(),
                    "7".to_owned(),
                ),
                ("NEHA_WORKER_ALWAYS_ON".to_owned(), "1".to_owned()),
            ],
        ),
    ] {
        let Some(target) = PgTarget::new().await else {
            eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let seed = seed_space(&directory.path().join("home"), Id::new()).await;
        let computer = Id::new();
        let key = "spaces/s/workspaces/c/gen-1-nonce.tar.gz";
        let database = seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE);
        let mut source = open_sqlite(&database).await;
        sqlx::query(
            "INSERT INTO computer_workspace_archives \
             (computer_id, state, last_awake_at, unassigned_since, archive_generation, \
              object_key, sha256, bytes, updated_at) \
             VALUES (?, 'archiving', ?, NULL, 1, ?, NULL, NULL, ?)",
        )
        .bind(computer.to_string())
        .bind(Timestamp::now().as_microseconds())
        .bind(key)
        .bind(Timestamp::now().as_microseconds())
        .execute(&mut source)
        .await
        .unwrap();
        source.close().await.unwrap();

        let before_pg: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        let migrated = migrate(&target, &seed.root, false, false, &env);
        assert_success(&migrated);
        let after_pg: i64 =
            sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
                .fetch_one(&target.admin)
                .await
                .unwrap();
        let next_due: i64 =
            sqlx::query_scalar("SELECT next_due_at FROM space_next_wakeups WHERE space_id = $1")
                .bind(*seed.space.as_uuid())
                .fetch_one(&target.admin)
                .await
                .unwrap();
        assert!(
            next_due >= before_pg + 60_000_000 && next_due <= after_pg + 60_000_000,
            "{label}: in-flight resume deadline {next_due} is not anchored to migration time \
             [{before_pg}, {after_pg}]"
        );
        let copied: (String, Option<String>) = sqlx::query_as(
            "SELECT state, object_key FROM computer_workspace_archives \
             WHERE space_id = $1 AND computer_id = $2",
        )
        .bind(*seed.space.as_uuid())
        .bind(computer.to_string())
        .fetch_one(&target.admin)
        .await
        .unwrap();
        assert_eq!(
            copied,
            ("archiving".to_owned(), Some(key.to_owned())),
            "{label}: the pending object key migrates with the in-flight row"
        );
        target.cleanup().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_overdue_queued_standing_run_is_due_after_migration() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let pg_now: i64 = sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    let scheduled_at = Timestamp::from_microseconds(pg_now - 25 * 60 * 60 * 1_000_000).unwrap();
    seed_overdue_standing_run(&seed, scheduled_at).await;
    let migrated = migrate(&target, &seed.root, false, false, &[]);
    assert_success(&migrated);
    assert!(stdout(&migrated).contains("space_next_wakeups: 0 -> 1"));
    let (next_due, now_after): (i64, i64) = sqlx::query_as(
        "SELECT next_due_at, (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT \
         FROM space_next_wakeups WHERE space_id = $1",
    )
    .bind(*seed.space.as_uuid())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert!(next_due <= now_after);
    let mut scanner = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(scanner) = neha_space::test_support::postgres::try_wake_scanner_lock(
                &target.runtime,
                "default",
            )
            .await
            .unwrap()
            {
                break scanner;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the wake scanner lock becomes free");
    let due = neha_space::test_support::postgres::due_wakeups_in(&mut scanner, &[seed.space])
        .await
        .unwrap();
    assert_eq!(due, vec![seed.space]);
    drop(scanner);
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_rolls_back_and_dry_run_detects_tampering() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    assert_success(&migrate(&target, &seed.root, false, false, &[]));
    let refused = migrate(&target, &seed.root, false, false, &[]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("already contains Neha data"));
    sqlx::query(
        "INSERT INTO space_leases (space_id, owner_id, fencing_token, heartbeat_at) \
         VALUES ($1, gen_random_uuid(), 42, now())",
    )
    .bind(*seed.space.as_uuid())
    .execute(&target.admin)
    .await
    .unwrap();
    let running = migrate(&target, &seed.root, false, true, &[]);
    assert!(!running.status.success());
    assert!(stderr(&running).contains("target Space is running"));
    sqlx::query("UPDATE space_leases SET owner_id = NULL, heartbeat_at = NULL")
        .execute(&target.admin)
        .await
        .unwrap();
    let leased = migrate(&target, &seed.root, false, true, &[]);
    assert!(!leased.status.success());
    assert!(stderr(&leased).contains("space_leases is not empty"));
    sqlx::query("DELETE FROM space_leases")
        .execute(&target.admin)
        .await
        .unwrap();
    // Simulate an expanded pre-contract target that still carries legacy `space_snapshots`:
    // both catalog enumeration and `--resume` non-empty refusal must cover it cleanly.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE TABLE space_snapshots \
         (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, \
          state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL);\n\
         ALTER TABLE space_snapshots OWNER TO {};\n\
         ALTER TABLE space_snapshots ENABLE ROW LEVEL SECURITY;\n\
         ALTER TABLE space_snapshots FORCE ROW LEVEL SECURITY;\n\
         CREATE POLICY neha_space_isolation ON space_snapshots \
         USING (space_id = neha_current_space_id()) \
         WITH CHECK (space_id = neha_current_space_id());\n\
         CREATE POLICY space_snapshots_migrate_read ON space_snapshots \
         FOR SELECT TO neha_migrate_reader USING (true);\n\
         GRANT SELECT ON space_snapshots TO neha_migrate_reader;\n\
         GRANT SELECT, INSERT, UPDATE, DELETE ON space_snapshots TO {};\n",
        target.owner, target.role
    )))
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO space_snapshots \
         (space_id, schema_version, state_format_version, seq, state_blob) \
         VALUES ($1, $2, 6, 0, $3)",
    )
    .bind(*seed.space.as_uuid())
    .bind(neha_space::SCHEMA_VERSION - 1)
    .bind(Vec::<u8>::new())
    .execute(&target.admin)
    .await
    .unwrap();
    let snapshot = migrate(&target, &seed.root, false, true, &[]);
    assert!(!snapshot.status.success());
    assert!(stderr(&snapshot).contains("space_snapshots is not empty"));
    sqlx::query("DROP TABLE space_snapshots")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query(
        "CREATE FUNCTION reject_migration_event() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected migration failure'; END $$",
    )
    .execute(&target.admin)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_migration_event BEFORE INSERT ON events \
         FOR EACH ROW EXECUTE FUNCTION reject_migration_event()",
    )
    .execute(&target.admin)
    .await
    .unwrap();
    let failed = migrate(&target, &seed.root, false, true, &[]);
    assert!(!failed.status.success());
    let events: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(events, 1);
    assert_eq!(accounts, 1);
    sqlx::query("DROP TRIGGER reject_migration_event ON events")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION reject_migration_event()")
        .execute(&target.admin)
        .await
        .unwrap();
    sqlx::query("DELETE FROM events WHERE seq = 1")
        .execute(&target.admin)
        .await
        .unwrap();
    let tampered = migrate(&target, &seed.root, true, false, &[]);
    assert!(!tampered.status.success());
    assert!(
        stderr(&tampered).contains("differs"),
        "{}",
        stderr(&tampered)
    );
    assert_success(&migrate(&target, &seed.root, false, true, &[]));
    assert_success(&migrate(&target, &seed.root, true, false, &[]));
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn master_keys_are_copied_rotated_or_written_without_regeneration() {
    let Some(same) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let source_kek = "11".repeat(32);
    let target_kek = "22".repeat(32);
    // Simulate a legacy SQLite Space whose master key was already sealed under
    // `source_kek` in `space_master_keys` (and without the plaintext key file).
    let source_kek_bytes = [0x11_u8; 32];
    let source_master_key: [u8; 32] = seed.master_key.as_slice().try_into().unwrap();
    let source_ciphertext = neha_space::kek::seal_master_key(
        &source_kek_bytes,
        &seed.space.to_string(),
        &source_master_key,
    )
    .unwrap();
    let mut source = open_sqlite(&seed.root.join("db").join(neha_space::SPACE_DATABASE_FILE)).await;
    sqlx::query(
        "INSERT INTO space_master_keys (space_id, ciphertext, created_at, kek_version) \
         VALUES (?, ?, 1, 1)",
    )
    .bind(seed.space.to_string())
    .bind(&source_ciphertext)
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();
    let _ = fs::remove_file(seed.root.join("secrets").join("master.key"));

    assert_success(&migrate(
        &same,
        &seed.root,
        false,
        false,
        &[("NEHA_KEK".to_owned(), source_kek.clone())],
    ));
    let copied: Vec<u8> = sqlx::query_scalar("SELECT ciphertext FROM space_master_keys")
        .fetch_one(&same.admin)
        .await
        .unwrap();
    assert_eq!(copied, source_ciphertext);
    let mut environment = same.env();
    environment.push(("NEHA_DEPLOYMENT_MODE".to_owned(), "standalone".to_owned()));
    environment.push(("NEHA_KEK".to_owned(), source_kek.clone()));
    Server::start(&seed.root, false, &environment).stop();
    same.cleanup().await;

    let rotated = PgTarget::new().await.unwrap();
    assert_success(&migrate(
        &rotated,
        &seed.root,
        false,
        false,
        &[
            ("NEHA_KEK".to_owned(), target_kek.clone()),
            ("NEHA_SOURCE_KEK".to_owned(), source_kek.clone()),
        ],
    ));
    let resealed: Vec<u8> = sqlx::query_scalar("SELECT ciphertext FROM space_master_keys")
        .fetch_one(&rotated.admin)
        .await
        .unwrap();
    assert_ne!(resealed, source_ciphertext);
    let mut environment = rotated.env();
    environment.push(("NEHA_DEPLOYMENT_MODE".to_owned(), "standalone".to_owned()));
    environment.push(("NEHA_KEK".to_owned(), target_kek));
    Server::start(&seed.root, false, &environment).stop();
    rotated.cleanup().await;

    let file = PgTarget::new().await.unwrap();
    assert_success(&migrate(
        &file,
        &seed.root,
        false,
        false,
        &[("NEHA_SOURCE_KEK".to_owned(), source_kek)],
    ));
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_master_keys")
        .fetch_one(&file.admin)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    let key_path = seed.root.join("secrets").join("master.key");
    assert_eq!(fs::read(&key_path).unwrap(), seed.master_key);
    assert_eq!(
        fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut environment = file.env();
    environment.push(("NEHA_DEPLOYMENT_MODE".to_owned(), "standalone".to_owned()));
    Server::start(&seed.root, false, &environment).stop();
    file.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_master_key_seals_under_a_target_kek_and_is_secured() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let seed = seed_space(&directory.path().join("home"), Id::new()).await;
    let key_path = seed.root.join("secrets").join("master.key");
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();
    let kek = "33".repeat(32);
    assert_success(&migrate(
        &target,
        &seed.root,
        false,
        false,
        &[("NEHA_KEK".to_owned(), kek.clone())],
    ));
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_master_keys")
        .fetch_one(&target.admin)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(
        fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut environment = target.env();
    environment.push(("NEHA_DEPLOYMENT_MODE".to_owned(), "standalone".to_owned()));
    environment.push(("NEHA_KEK".to_owned(), kek));
    Server::start(&seed.root, false, &environment).stop();
    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_and_two_spaces_migrate_together() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let first = seed_space(&directory.path().join("fixture"), Id::new()).await;
    let host = HostStore::open(&root).await.unwrap();
    let account = host
        .create_account("owner@example.com", "Owner", &first.password_hash, true, 3)
        .await
        .unwrap();
    let local = host
        .create_local_account(
            "migrated-user",
            "Migrated User",
            &first.password_hash,
            false,
            1,
        )
        .await
        .unwrap();
    let first_id = Id::new();
    let second_id = Id::new();
    host.insert_space(first_id, "first", "First", account.id)
        .await
        .unwrap();
    host.insert_space(second_id, "second", "Second", account.id)
        .await
        .unwrap();
    host.ensure_space_member(first_id, account.id, "owner")
        .await
        .unwrap();
    host.ensure_space_member(second_id, account.id, "owner")
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(first_id.to_string()), first_id).await;
    seed_space(&root.join("spaces").join(second_id.to_string()), second_id).await;
    drop(host);
    let host_key = [0x42_u8; 32];
    let host_key_path = root.join("host").join("host.key");
    fs::write(&host_key_path, host_key).unwrap();
    fs::set_permissions(&host_key_path, fs::Permissions::from_mode(0o600)).unwrap();
    let totp_seed = [0x11_u8; 20];
    let sealed_seed = neha_deployment::test_support::hosting::seal_authenticator_seed(
        &host_key, account.id, &totp_seed,
    );
    let totp_secret = data_encoding::BASE32_NOPAD.encode(&totp_seed);
    let last_step =
        neha_host::authenticator::unix_now() / neha_host::authenticator::PERIOD_SECS - 1;
    let now = Timestamp::now().as_microseconds();
    {
        let mut host_db = open_sqlite(&root.join("host").join("host.db")).await;
        sqlx::query(
            "INSERT INTO host_passkeys \
             (credential_id, account_id, passkey_json, name, created_at) \
             VALUES (?, ?, '{}', 'migrated key', ?)",
        )
        .bind([21_u8; 32].as_slice())
        .bind(account.id.to_string())
        .bind(now)
        .execute(&mut host_db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_authenticators \
             (account_id, sealed_seed, confirmed, last_step, updated_at) \
             VALUES (?, ?, 1, ?, ?)",
        )
        .bind(account.id.to_string())
        .bind(sealed_seed.clone())
        .bind(i64::try_from(last_step).unwrap())
        .bind(now)
        .execute(&mut host_db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO host_device_logins \
             (device_id, code_hash, poll_hash, token_hash, client_name, status, account_id, \
              expires_at, created_at) \
             VALUES ('migrated-device', ?, ?, ?, 'migrated cli', 'pending', NULL, ?, ?)",
        )
        .bind([22_u8; 32].as_slice())
        .bind([23_u8; 32].as_slice())
        .bind([24_u8; 32].as_slice())
        .bind(now + 15 * 60 * 1_000_000)
        .bind(now)
        .execute(&mut host_db)
        .await
        .unwrap();
        host_db.close().await.unwrap();
    }
    let mut running = Server::start(&root.join("spaces").join(second_id.to_string()), false, &[]);
    let refused = migrate(&target, &root, true, false, &[]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("stop the Space first"));
    running.stop();
    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);
    let report = stdout(&migrated);
    assert!(report.contains("Mode: multi-Space deployment"), "{report}");
    assert!(report.contains("Host tables:"), "{report}");
    assert!(report.contains(&format!("Space {first_id}:")), "{report}");
    assert!(report.contains(&format!("Space {second_id}:")), "{report}");
    let host_version: (i64, i64) =
        sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(host_version, (HOST_SCHEMA_VERSION, HOST_SCHEMA_VERSION));
    let (local_email, local_username): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT email, username FROM host_accounts WHERE id = $1")
            .bind(local.id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(local_email, None);
    assert_eq!(local_username.as_deref(), Some("migrated-user"));
    let migrated_seed: Vec<u8> =
        sqlx::query_scalar("SELECT sealed_seed FROM host_authenticators WHERE account_id = $1")
            .bind(account.id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(migrated_seed, sealed_seed);
    let passkeys: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM host_passkeys WHERE account_id = $1")
            .bind(account.id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(passkeys, 1);
    let devices: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM host_device_logins WHERE device_id = 'migrated-device'",
    )
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(devices, 1);
    assert_success(&migrate(&target, &root, true, false, &[]));

    let host_key_hex: String = fs::read(root.join("host").join("host.key"))
        .unwrap()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut host_server = Server::start_host(
        &root,
        &[
            ("NEHA_DEPLOYMENT_MODE".to_owned(), "cluster".to_owned()),
            ("NEHA_DATABASE_URL".to_owned(), target.runtime_url.clone()),
            ("NEHA_PUBLIC_URL".to_owned(), "http://localhost".to_owned()),
            ("NEHA_HOST_KEY".to_owned(), host_key_hex),
            (
                "NEHA_GATEWAY_SECRET".to_owned(),
                "test-gateway-secret".to_owned(),
            ),
            ("NEHA_TRUSTED_PROXIES".to_owned(), "127.0.0.1/32".to_owned()),
        ],
    );
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let password = client
        .post(format!("{}/api/host/login", host_server.url))
        .header(reqwest::header::HOST, "localhost")
        .header(reqwest::header::ORIGIN, "http://localhost")
        .json(&json!({"identifier": "owner@example.com", "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(password.status(), reqwest::StatusCode::OK);
    let password: serde_json::Value = password.json().await.unwrap();
    assert_eq!(password["totp_required"], json!(true));
    let challenge = password["challenge"].as_str().unwrap();
    let code = neha_host::test_support::authenticator::code(&totp_secret);
    let signed_in = client
        .post(format!("{}/api/host/login/totp", host_server.url))
        .header(reqwest::header::HOST, "localhost")
        .header(reqwest::header::ORIGIN, "http://localhost")
        .json(&json!({"challenge": challenge, "code": code}))
        .send()
        .await
        .unwrap();
    assert_eq!(signed_in.status(), reqwest::StatusCode::OK);
    assert!(signed_in.headers().get("set-cookie").is_some());
    host_server.stop();

    let unknown = Id::new();
    sqlx::query(
        "INSERT INTO host_spaces \
         (id, address, name, owner_account_id, status, created_at, deleted_at) \
         VALUES ($1, 'unknown', 'Unknown', $2, 'active', 1, NULL)",
    )
    .bind(unknown.to_string())
    .bind(account.id.to_string())
    .execute(&target.admin)
    .await
    .unwrap();
    let refused = migrate(&target, &root, false, true, &[]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("Space ids absent from the source"));

    target.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirmed_host_authenticator_requires_a_fresh_host_target() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let host = HostStore::open(&root).await.unwrap();
    let account = host
        .create_account("totp@example.com", "TOTP", "hash", false, 1)
        .await
        .unwrap();
    drop(host);
    let host_key = [0x43_u8; 32];
    fs::write(root.join("host").join("host.key"), host_key).unwrap();
    let sealed = neha_deployment::test_support::hosting::seal_authenticator_seed(
        &host_key,
        account.id,
        &[0x12_u8; 20],
    );
    let mut source = open_sqlite(&root.join("host").join("host.db")).await;
    sqlx::query(
        "INSERT INTO host_authenticators \
         (account_id, sealed_seed, confirmed, last_step, updated_at) \
         VALUES (?, ?, 1, 0, 1)",
    )
    .bind(account.id.to_string())
    .bind(sealed)
    .execute(&mut source)
    .await
    .unwrap();
    source.close().await.unwrap();

    for version in [HOST_SCHEMA_VERSION - 1, HOST_SCHEMA_VERSION - 2] {
        let Some(target) = PgTarget::new().await else {
            return;
        };
        initialize_target(&target, &root.join("unused-credential"));
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(version)
            .execute(&target.admin)
            .await
            .unwrap();
        for (dry_run, resume) in [(true, false), (false, false), (false, true)] {
            let refused = migrate(&target, &root, dry_run, resume, &[]);
            assert!(!refused.status.success());
            let expected = format!(
                "confirmed Host Authenticators require a fresh Host \
                 {HOST_SCHEMA_VERSION}/{HOST_SCHEMA_VERSION} target"
            );
            assert!(stderr(&refused).contains(&expected), "{}", stderr(&refused));
            let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM host_accounts")
                .fetch_one(&target.admin)
                .await
                .unwrap();
            assert_eq!(accounts, 0, "the refusal must precede target writes");
        }
        target.cleanup().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pre_watermark_v12_host_sqlite_migrates_and_backfills_subjects_on_postgres() {
    let Some(target) = PgTarget::new().await else {
        eprintln!("skipping migrate-db: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("deployment");
    let fixture_space = seed_space(&directory.path().join("fixture"), Id::new()).await;
    let host = HostStore::open(&root).await.unwrap();
    let owner = host
        .create_account(
            "legacy-owner@example.com",
            "Legacy Owner",
            &fixture_space.password_hash,
            true,
            2,
        )
        .await
        .unwrap();
    let space_id = Id::new();
    host.insert_space(space_id, "legacy-mig", "Legacy Mig", owner.id)
        .await
        .unwrap();
    host.activate_space(space_id).await.unwrap();
    host.ensure_space_member(space_id, owner.id, "owner")
        .await
        .unwrap();
    seed_space(&root.join("spaces").join(space_id.to_string()), space_id).await;
    drop(host);

    // Strip the additive N5-3 PR 2 columns and indexes from the stopped SQLite
    // Host DB to simulate a real pre-PR2 v12 deployment source.
    {
        let mut source = open_sqlite(&root.join("host").join("host.db")).await;
        for stmt in [
            "DROP INDEX IF EXISTS space_members_space_subject",
            "DROP INDEX IF EXISTS space_members_subject",
            "ALTER TABLE host_spaces DROP COLUMN directory_synced_seq",
            "ALTER TABLE space_members DROP COLUMN subject",
        ] {
            sqlx::query(stmt).execute(&mut source).await.unwrap();
        }
        source.close().await.unwrap();
    }

    let migrated = migrate(&target, &root, false, false, &[]);
    assert_success(&migrated);

    // Migrated rows arrive cleanly in PostgreSQL with NULL watermark and subject.
    let synced_seq: Option<i64> =
        sqlx::query_scalar("SELECT directory_synced_seq FROM host_spaces WHERE id = $1")
            .bind(space_id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert_eq!(synced_seq, None);
    let subject_before: Option<String> = sqlx::query_scalar(
        "SELECT subject FROM space_members WHERE space_id = $1 AND account_id = $2",
    )
    .bind(space_id.to_string())
    .bind(owner.id.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert_eq!(subject_before, None);

    // Boot the real Host server against PostgreSQL, sign in, and call
    // `GET /api/host/spaces` to verify live migration + subject/watermark backfill.
    let host_key_path = root.join("host").join("host.key");
    fs::write(&host_key_path, [0x55_u8; 32]).unwrap();
    fs::set_permissions(&host_key_path, fs::Permissions::from_mode(0o600)).unwrap();
    let mut host_server = Server::start_host(
        &root,
        &[
            ("NEHA_DEPLOYMENT_MODE".to_owned(), "cluster".to_owned()),
            ("NEHA_DATABASE_URL".to_owned(), target.runtime_url.clone()),
            ("NEHA_PUBLIC_URL".to_owned(), "http://localhost".to_owned()),
            ("NEHA_HOST_KEY".to_owned(), "55".repeat(32)),
            (
                "NEHA_GATEWAY_SECRET".to_owned(),
                "test-gateway-secret".to_owned(),
            ),
            ("NEHA_TRUSTED_PROXIES".to_owned(), "127.0.0.1/32".to_owned()),
        ],
    );
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let signed_in = client
        .post(format!("{}/api/host/login", host_server.url))
        .header(reqwest::header::HOST, "localhost")
        .header(reqwest::header::ORIGIN, "http://localhost")
        .json(&json!({"identifier": "legacy-owner@example.com", "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(signed_in.status(), reqwest::StatusCode::OK);
    let cookie = signed_in
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let listed = client
        .get(format!("{}/api/host/spaces", host_server.url))
        .header(reqwest::header::HOST, "localhost")
        .header(reqwest::header::COOKIE, cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = listed.json().await.unwrap();
    let spaces = body["spaces"].as_array().expect("spaces array");
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0]["id"], json!(space_id));
    assert!(spaces[0].get("directory_synced_seq").is_none());
    host_server.stop();

    // After the first live sync, both `space_members.subject` and
    // `host_spaces.directory_synced_seq` are populated in PostgreSQL.
    let subject_after: Option<String> = sqlx::query_scalar(
        "SELECT subject FROM space_members WHERE space_id = $1 AND account_id = $2",
    )
    .bind(space_id.to_string())
    .bind(owner.id.to_string())
    .fetch_one(&target.admin)
    .await
    .unwrap();
    assert!(
        subject_after.as_deref().is_some_and(|s| !s.is_empty()),
        "space_members.subject must be populated on PostgreSQL after live sync"
    );
    let synced_after: Option<i64> =
        sqlx::query_scalar("SELECT directory_synced_seq FROM host_spaces WHERE id = $1")
            .bind(space_id.to_string())
            .fetch_one(&target.admin)
            .await
            .unwrap();
    assert!(
        synced_after.is_some_and(|seq| seq > 0),
        "host_spaces.directory_synced_seq must be populated on PostgreSQL after live sync"
    );

    target.cleanup().await;
}
