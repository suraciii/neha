//! Projection-reader contracts through the real command dispatcher and HTTP routes.

use std::sync::Arc;

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{
    APP_CARD_KIND, Author, Event, EventDraft, EventKind, GroupPrincipal, GroupRole,
    MAX_GROUP_CANVAS_BYTES, PageAccess, SKILL_SAVE_CARD_KIND, VIEW_CARD_KIND,
};
use neha::seq::Seq;
use neha::surface::{
    CommandCall, GroupCreate, RunItemDetail, RunItemTarget, RunList, RunTrace, Search,
};
use neha::time::Timestamp;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection as _, Row as _};

use crate::Running;
use crate::commands::Outcome;
#[cfg(feature = "postgres")]
use crate::config::Storage;
use crate::home::Home;
use crate::identity::{Account, Session};
use crate::server::ApiError;
use neha_record::state::{ActionView, RunStatus};
#[cfg(feature = "postgres")]
use neha_record_sql::store::read::RunListQuery;
use neha_record_sql::store::{AppendRequest, ProjectedStore, Store, StoreError, StoreReader};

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
        home: Home,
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
            Arc::new(neha_record::clock::ManualClock::default()),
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
        let url = neha_record_sql::postgres::test_database_url()?;
        let (pool, schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        Some(Self::open_postgres(url, pool, schema).await)
    }

    /// Opens an isolated schema for a contract that runs schema DDL.
    #[cfg(feature = "postgres")]
    async fn postgres_isolated() -> Option<Self> {
        let url = neha_record_sql::postgres::test_database_url()?;
        let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
        Some(Self::open_postgres(url, pool, schema).await)
    }

    #[cfg(feature = "postgres")]
    async fn open_postgres(url: String, pool: Arc<sqlx::PgPool>, schema: String) -> Self {
        let control = neha_record_sql::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path()).unwrap();
        let space = Id::new();
        let server = Arc::new(
            crate::test_support::server::open_postgres_with_clock(
                home.clone(),
                (*pool).clone(),
                control,
                space,
                Arc::new(neha_record::clock::ManualClock::default()),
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
        Self::Postgres {
            _directory: directory,
            home,
            running,
            _pool: pool,
            space,
            schema,
            url,
        }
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
        self.command_with_id(user, Id::new(), command).await
    }

    async fn command_with_id(
        &self,
        user: &User,
        command_id: Id,
        command: CommandCall,
    ) -> Result<Outcome, ApiError> {
        crate::commands::execute(
            &self.running().command_context(),
            &user.account,
            &user.session,
            command_id,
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

    /// Shuts down the server and drops this fixture's isolated test schema.
    #[cfg(feature = "postgres")]
    async fn shutdown_and_drop_schema(self) {
        let (url, schema) = match &self {
            Self::Postgres { url, schema, .. } => (url.clone(), schema.clone()),
            Self::Sqlite { .. } => unreachable!("only the PostgreSQL fixture owns a schema"),
        };
        self.shutdown().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    /// Stops and reopens one PostgreSQL Space on the same Home and Space id.
    #[cfg(feature = "postgres")]
    async fn restart_postgres(self) -> Self {
        let Self::Postgres {
            _directory,
            home,
            running,
            _pool,
            space,
            schema,
            url,
        } = self
        else {
            panic!("restart_postgres needs the PostgreSQL fixture");
        };
        running.shutdown().await;
        let control = neha_record_sql::postgres::control_pool_from(&_pool)
            .await
            .unwrap();
        let server = Arc::new(
            crate::test_support::server::open_postgres_with_clock(
                home.clone(),
                (*_pool).clone(),
                control,
                space,
                Arc::new(neha_record::clock::ManualClock::default()),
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
        Self::Postgres {
            _directory,
            home,
            running,
            _pool,
            space,
            schema,
            url,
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
                sqlx::query("UPDATE runs SET usage_uncached_input = ? WHERE run_id = ?")
                    .bind(uncached_input)
                    .bind(run.to_string())
                    .execute(&mut connection)
                    .await
                    .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, *space)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE runs SET usage_uncached_input = $2 \
                     WHERE space_id = $1 AND run_id = $3",
                )
                .bind(*space.as_uuid())
                .bind(uncached_input)
                .bind(run.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
                tx.commit().await.unwrap();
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
                sqlx::query("UPDATE runs SET started_at = NULL WHERE run_id = ?")
                    .bind(run.to_string())
                    .execute(&mut connection)
                    .await
                    .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, *space)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE runs SET started_at = NULL WHERE space_id = $1 AND run_id = $2",
                )
                .bind(*space.as_uuid())
                .bind(run.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
        }
    }

    async fn set_standing_firing_details(&self, work: Id, scheduled_at: i64) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE standing_firings \
                     SET run_status = 'failed', run_error = 'private run failure' \
                     WHERE work_id = ? AND scheduled_at = ?",
                )
                .bind(work.to_string())
                .bind(scheduled_at)
                .execute(&mut connection)
                .await
                .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, *space)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE standing_firings \
                     SET run_status = 'failed', run_error = 'private run failure' \
                     WHERE space_id = $1 AND work_id = $2 AND scheduled_at = $3",
                )
                .bind(*space.as_uuid())
                .bind(work.to_string())
                .bind(scheduled_at)
                .execute(tx.conn_mut())
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
        }
    }

    /// Rebuilds the schema 69 usage summary tables from the raw `runs` and
    /// `usage_records` rows, so a test that edits canonical rows directly keeps
    /// the maintained totals consistent with them.
    async fn refresh_usage_totals(&self) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                let mut exec = neha_record_sql::db::DbExec::Sqlite(&mut connection);
                neha_record_sql::store::projection_metadata::rebuild_usage_totals_in_tx(&mut exec)
                    .await
                    .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, *space)
                    .await
                    .unwrap();
                neha_record_sql::store::postgres::rebuild_usage_totals_in_transaction(
                    tx.conn_mut(),
                    *space,
                )
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
        }
    }

    /// Writes the raw split `uncached_input` counters of one Bot's totals row
    /// to exercise corrupt and saturated stored rows.
    async fn set_bot_usage_total_uncached(&self, bot: Id, hi: i64, lo: i64) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE bot_usage_totals \
                     SET uncached_input_hi = ?, uncached_input_lo = ? WHERE bot_id = ?",
                )
                .bind(hi)
                .bind(lo)
                .bind(bot.to_string())
                .execute(&mut connection)
                .await
                .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, *space)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE bot_usage_totals \
                     SET uncached_input_hi = $2, uncached_input_lo = $3 \
                     WHERE space_id = $1 AND bot_id = $4",
                )
                .bind(*space.as_uuid())
                .bind(hi)
                .bind(lo)
                .bind(bot.to_string())
                .execute(tx.conn_mut())
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
        }
    }

    async fn corrupt_standing_firing(&self, work: Id, scheduled_at: i64) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE standing_firings SET outcome_json = '{not json' \
                     WHERE work_id = ? AND scheduled_at = ?",
                )
                .bind(work.to_string())
                .bind(scheduled_at)
                .execute(&mut connection)
                .await
                .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, *space)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE standing_firings SET outcome_json = '{not json' \
                     WHERE space_id = $1 AND work_id = $2 AND scheduled_at = $3",
                )
                .bind(*space.as_uuid())
                .bind(work.to_string())
                .bind(scheduled_at)
                .execute(tx.conn_mut())
                .await
                .unwrap();
                tx.commit().await.unwrap();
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
                let mut tx = neha_sql::db::ScopedPgTx::begin_read(_pool, *space)
                    .await
                    .unwrap();
                // Tiny fixtures do not yield natural index plans. This setting
                // proves index availability and key shape only; it is not a
                // claim about the production planner's chosen access path.
                sqlx::query("SET LOCAL enable_seqscan = off")
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
                let rows = sqlx::query(
                    "EXPLAIN (FORMAT TEXT) SELECT seq FROM events \
                     WHERE space_id = $1 AND kind IN ($2, $3, $4) AND seq > $5 ORDER BY kind, seq",
                )
                .bind(*space.as_uuid())
                .bind(EventKind::PluginInstalled.as_str())
                .bind(EventKind::PluginUpdated.as_str())
                .bind(EventKind::PluginRemoved.as_str())
                .bind(0_i64)
                .fetch_all(tx.conn_mut())
                .await
                .unwrap();
                rows.iter()
                    .map(|row| row.get::<String, _>("QUERY PLAN"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
    }

    async fn run_query_plans(&self) -> (String, String, String, String, String, String, String) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                async fn plan(connection: &mut sqlx::SqliteConnection, sql: &str) -> String {
                    sqlx::query(sqlx::AssertSqlSafe(sql))
                        .fetch_all(&mut *connection)
                        .await
                        .unwrap()
                        .iter()
                        .map(|row| row.get::<String, _>("detail"))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                let history = plan(
                    &mut connection,
                    "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
                     WHERE acting_id = 'acting' AND subagent IS NULL \
                       AND status IN ('succeeded', 'failed', 'cancelled') \
                     ORDER BY COALESCE(started_seq, seq) DESC LIMIT 2",
                )
                .await;
                let subagent = plan(
                    &mut connection,
                    "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
                     WHERE subagent = 'subagent' AND chat_id = 'chat' AND bot_id = 'bot' \
                       AND acting_id = 'acting' ORDER BY seq DESC LIMIT 1",
                )
                .await;
                let thread = plan(
                    &mut connection,
                    "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
                     INDEXED BY runs_subagent_thread \
                     WHERE chat_id = 'chat' AND thread_id IS NULL AND bot_id = 'bot' \
                       AND acting_id = 'acting' AND subagent IS NOT NULL ORDER BY seq DESC",
                )
                .await;
                let approvals_run = plan(
                    &mut connection,
                    "EXPLAIN QUERY PLAN SELECT approval_id FROM approvals \
                     WHERE run_id = 'run'",
                )
                .await;
                let chat_thread = plan(
                    &mut connection,
                    "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
                     INDEXED BY runs_chat_thread_seq \
                     WHERE chat_id = 'chat' AND thread_id = 'thread' AND subagent IS NULL \
                     ORDER BY seq DESC LIMIT 1",
                )
                .await;
                let subagent_parent = plan(
                    &mut connection,
                    "EXPLAIN QUERY PLAN SELECT run_id FROM runs \
                     WHERE subagent_parent = 'parent' AND subagent IS NOT NULL",
                )
                .await;
                let file_sha256 = plan(
                    &mut connection,
                    "EXPLAIN QUERY PLAN SELECT file_id FROM files \
                     INDEXED BY files_sha256 \
                     WHERE sha256 = 'abc' AND chat_id = 'chat' AND name = 'a.txt' \
                       AND media_type = 'text/plain' ORDER BY seq ASC LIMIT 1",
                )
                .await;
                (
                    history,
                    subagent,
                    thread,
                    approvals_run,
                    chat_thread,
                    subagent_parent,
                    file_sha256,
                )
            }
            #[cfg(feature = "postgres")]
            Self::Postgres {
                _pool,
                space,
                url,
                schema,
                ..
            } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_read(_pool, *space)
                    .await
                    .unwrap();
                sqlx::query("SET LOCAL enable_seqscan = off")
                    .execute(tx.conn_mut())
                    .await
                    .unwrap();
                async fn plan(
                    conn: &mut sqlx::postgres::PgConnection,
                    space: Id,
                    sql: &'static str,
                    bindings: Vec<String>,
                ) -> String {
                    let mut query = sqlx::query(sql).bind(*space.as_uuid());
                    for binding in bindings {
                        query = query.bind(binding);
                    }
                    query
                        .fetch_all(conn)
                        .await
                        .unwrap()
                        .iter()
                        .map(|row| row.get::<String, _>("QUERY PLAN"))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                let history = plan(
                    tx.conn_mut(),
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND acting_id = $2 AND subagent IS NULL \
                       AND status IN ('succeeded', 'failed', 'cancelled') \
                     ORDER BY COALESCE(started_seq, seq) DESC LIMIT 2",
                    vec!["acting".to_owned()],
                )
                .await;
                let subagent = plan(
                    tx.conn_mut(),
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND subagent = $2 AND chat_id = $3 \
                       AND bot_id = $4 AND acting_id = $5 \
                     ORDER BY seq DESC LIMIT 1",
                    vec![
                        "subagent".to_owned(),
                        "chat".to_owned(),
                        "bot".to_owned(),
                        "acting".to_owned(),
                    ],
                )
                .await;
                let thread = plan(
                    tx.conn_mut(),
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND chat_id = $2 AND thread_id IS NULL \
                       AND bot_id = $3 AND acting_id = $4 AND subagent IS NOT NULL",
                    vec!["chat".to_owned(), "bot".to_owned(), "acting".to_owned()],
                )
                .await;
                let approvals_run = plan(
                    tx.conn_mut(),
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT approval_id FROM approvals \
                     WHERE space_id = $1 AND run_id = $2",
                    vec!["run".to_owned()],
                )
                .await;
                let chat_thread = plan(
                    tx.conn_mut(),
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND chat_id = $2 AND thread_id = $3 \
                       AND subagent IS NULL ORDER BY seq DESC LIMIT 1",
                    vec!["chat".to_owned(), "thread".to_owned()],
                )
                .await;
                drop(tx);
                // Seed realistic Subagent parent and File sha256 cardinality in
                // a rolled-back admin transaction and ANALYZE so PostgreSQL's
                // real cost model chooses `runs_subagent_parent` over
                // `runs_subagent_thread` and `files_sha256` over
                // `files_chat_seq`.
                let admin = neha_record_sql::postgres::test_admin_pool(url, schema)
                    .await
                    .unwrap();
                let mut atx = admin.begin().await.unwrap();
                sqlx::query(
                    "INSERT INTO runs \
                     (space_id, run_id, chat_id, thread_id, bot_id, acting_id, command_id, \
                      message_id, origin, quiet, status, seq, usage_seq, cwd_writable, \
                      usage_uncached_input, usage_cache_read, usage_cache_write, usage_output, \
                      usage_reasoning, steps_json, plan_json, subagent, \
                      subagent_parent) \
                     SELECT $1, 'synth-sub-' || i, 'chat-' || (i % 5), NULL, 'bot', 'acting', \
                            'cmd', 'msg', 'subagent', 0, 'succeeded', 100000 + i, 0, 0, \
                            0, 0, 0, 0, 0, '[]', '[]', 'sub-' || i, 'parent-' || i \
                     FROM generate_series(1, 300) AS i",
                )
                .bind(*space.as_uuid())
                .execute(&mut *atx)
                .await
                .unwrap();
                sqlx::query(
                    "INSERT INTO files \
                     (space_id, file_id, chat_id, name, name_folded, media_type, sha256, \
                      size, author, at, seq) \
                     SELECT $1, 'synth-file-' || i, 'chat', 'a.txt', 'a.txt', 'text/plain', \
                            'sha-' || i, 10, '{\"user\":\"u\"}', i, 100000 + i \
                     FROM generate_series(1, 300) AS i",
                )
                .bind(*space.as_uuid())
                .execute(&mut *atx)
                .await
                .unwrap();
                sqlx::query("ANALYZE runs, files")
                    .execute(&mut *atx)
                    .await
                    .unwrap();
                sqlx::query("SET LOCAL enable_seqscan = off")
                    .execute(&mut *atx)
                    .await
                    .unwrap();
                let subagent_parent = plan(
                    &mut atx,
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND subagent_parent = $2 AND subagent IS NOT NULL",
                    vec!["parent-42".to_owned()],
                )
                .await;
                let file_sha256 = plan(
                    &mut atx,
                    *space,
                    "EXPLAIN (FORMAT TEXT) SELECT file_id FROM files \
                     WHERE space_id = $1 AND sha256 = $2 AND chat_id = $3 \
                       AND name = $4 AND media_type = $5 ORDER BY seq ASC LIMIT 1",
                    vec![
                        "sha-42".to_owned(),
                        "chat".to_owned(),
                        "a.txt".to_owned(),
                        "text/plain".to_owned(),
                    ],
                )
                .await;
                atx.rollback().await.unwrap();
                admin.close().await;
                (
                    history,
                    subagent,
                    thread,
                    approvals_run,
                    chat_thread,
                    subagent_parent,
                    file_sha256,
                )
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
                neha_record_sql::schema::migrate(&mut connection)
                    .await
                    .unwrap();
                neha_record_sql::schema::migrate(&mut connection)
                    .await
                    .unwrap();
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
        let foreign_file = Id::new();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, foreign_space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO messages \
                 (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
                  runs_json, mentions_json, all_bots, compacted) \
                 VALUES ($1, $2, $3, $4, 'foreign', 'foreign', 0, 1, '[]', '[]', 0, 0)",
            )
            .bind(*foreign_space.as_uuid())
            .bind(foreign_message.to_string())
            .bind(foreign_chat.to_string())
            .bind(json!({"kind": "user", "id": Id::new()}).to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO files \
                 (space_id, file_id, chat_id, name, name_folded, media_type, sha256, size, \
                  author, at, seq) \
                 VALUES ($1, $2, $3, 'foreign', 'foreign', 'application/octet-stream', \
                         $4, 1, $5, 0, 1)",
            )
            .bind(*foreign_space.as_uuid())
            .bind(foreign_file.to_string())
            .bind(foreign_chat.to_string())
            .bind("f".repeat(64))
            .bind(json!({"kind": "user", "id": Id::new()}).to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        let rows = self
            .reader()
            .messages_after(foreign_chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert!(rows.is_empty(), "another Space's row leaked: {rows:?}");
        assert!(
            self.reader()
                .message_by_id(foreign_message)
                .await
                .unwrap()
                .is_none()
        );
        let foreign_task = Id::new();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, foreign_space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO tasks \
                 (space_id, task_id, group_id, root_message_id, thread_id, owner_id, state, \
                  created, changed_seq, tags_json, needs_json) \
                 VALUES ($1, $2, $3, $4, $4, $5, 'ready', 0, 1, '[]', '[]')",
            )
            .bind(*foreign_space.as_uuid())
            .bind(foreign_task.to_string())
            .bind(foreign_chat.to_string())
            .bind(foreign_message.to_string())
            .bind(Id::new().to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        assert!(
            self.reader()
                .tasks_for_groups(&[foreign_chat], false)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            self.reader()
                .task_by_id(foreign_task)
                .await
                .unwrap()
                .is_none()
        );
        let rows = self
            .reader()
            .search_messages("foreign", &[foreign_chat], false, None, None, 21)
            .await
            .unwrap();
        assert!(
            rows.is_empty(),
            "another Space's search row leaked: {rows:?}"
        );
        let files = self
            .reader()
            .search_files("foreign", &[foreign_chat], None, None, 21)
            .await
            .unwrap();
        assert!(files.is_empty(), "another Space's File leaked: {files:?}");
        assert!(
            self.reader()
                .file_by_id(foreign_file)
                .await
                .unwrap()
                .is_none()
        );
        let foreign_run = Id::new();
        let foreign_bot = Id::new();
        let foreign_acting = Id::new();
        let foreign_command = Id::new();
        let foreign_message = Id::new();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, foreign_space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO runs \
                 (space_id, run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, \
                  quiet, standing_manual, status, seq, usage_seq, cwd_writable, usage_uncached_input, \
                  usage_cache_read, usage_cache_write, usage_output, usage_reasoning, steps_json, \
                  plan_json, delivered) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, 'user', 0, 0, 'succeeded', 1, 1, 0, \
                         0, 0, 0, 0, 0, '[]', '[]', 0)",
            )
            .bind(*foreign_space.as_uuid())
            .bind(foreign_run.to_string())
            .bind(foreign_chat.to_string())
            .bind(foreign_bot.to_string())
            .bind(foreign_acting.to_string())
            .bind(foreign_command.to_string())
            .bind(foreign_message.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        assert!(
            self.reader()
                .run_snapshot(foreign_run)
                .await
                .unwrap()
                .is_none()
        );
        let runs = self
            .reader()
            .run_page(RunListQuery {
                acting: foreign_acting,
                chats: vec![foreign_chat],
                bot: None,
                chat: None,
                thread: None,
                before_seq: None,
                terminal_limit: 2,
            })
            .await
            .unwrap();
        assert!(
            runs.runs.is_empty(),
            "another Space's Run leaked: {:?}",
            runs.runs
        );
        let foreign_work = Id::new();
        {
            let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, foreign_space)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO standing_firings \
                 (space_id, work_id, scheduled_at, fired_at, seq, outcome_json) \
                 VALUES ($1, $2, 1, 0, 1, '{\"kind\":\"skipped\",\"reason\":\"paused\"}')",
            )
            .bind(*foreign_space.as_uuid())
            .bind(foreign_work.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        assert!(
            self.reader()
                .automation_history(foreign_work, 20)
                .await
                .unwrap()
                .expect("an RLS-empty Automation history is complete")
                .is_empty(),
            "another Space's Automation history leaked"
        );
        assert_ne!(*space, foreign_space);
    }
}

/// Storage-only fixture: no server, worker, or scheduler can consume test Runs.
enum ProjectionFixture {
    Sqlite {
        _directory: tempfile::TempDir,
        home: Home,
        projected: Arc<ProjectedStore>,
    },
    #[cfg(feature = "postgres")]
    Postgres {
        _directory: tempfile::TempDir,
        projected: Arc<ProjectedStore>,
        _pool: Arc<sqlx::PgPool>,
        space: Id,
    },
}

impl ProjectionFixture {
    async fn sqlite() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let home = Home::open(directory.path().join("space")).unwrap();
        let record = Arc::new(Store::open(&home).await.unwrap());
        let projected = ProjectedStore::open(record).await.unwrap();
        Self::Sqlite {
            _directory: directory,
            home,
            projected,
        }
    }

    #[cfg(feature = "postgres")]
    async fn postgres() -> Option<Self> {
        let url = neha_record_sql::postgres::test_database_url()?;
        let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let space = Id::new();
        let record = Arc::new(Store::from_backend(Arc::new(
            neha_record_sql::store::postgres::PostgresStore::open((*pool).clone(), space)
                .await
                .unwrap(),
        )));
        let projected = ProjectedStore::open(record).await.unwrap();
        Some(Self::Postgres {
            _directory: directory,
            projected,
            _pool: pool,
            space,
        })
    }

    fn projected(&self) -> &Arc<ProjectedStore> {
        match self {
            Self::Sqlite { projected, .. } => projected,
            #[cfg(feature = "postgres")]
            Self::Postgres { projected, .. } => projected,
        }
    }

    fn reader(&self) -> StoreReader {
        self.projected().record().reader()
    }

    async fn append(&self, request: AppendRequest) -> Vec<Event> {
        self.projected().append(request).await.unwrap().events
    }

    async fn set_standing_firing_seq(&self, work: Id, scheduled_at: i64, seq: Option<i64>) {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE standing_firings SET seq = ? \
                     WHERE work_id = ? AND scheduled_at = ?",
                )
                .bind(seq)
                .bind(work.to_string())
                .bind(scheduled_at)
                .execute(&mut connection)
                .await
                .unwrap();
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(_pool, *space)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE standing_firings SET seq = $2 \
                     WHERE space_id = $1 AND work_id = $3 AND scheduled_at = $4",
                )
                .bind(*space.as_uuid())
                .bind(seq)
                .bind(work.to_string())
                .bind(scheduled_at)
                .execute(tx.conn_mut())
                .await
                .unwrap();
                tx.commit().await.unwrap();
            }
        }
    }

    async fn automation_firing_seqs(&self, work: Id) -> Vec<(i64, Option<i64>)> {
        match self {
            Self::Sqlite { home, .. } => {
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(home.db_path())
                    .create_if_missing(false);
                let mut connection = sqlx::SqliteConnection::connect_with(&options)
                    .await
                    .unwrap();
                sqlx::query_as(
                    "SELECT scheduled_at, seq FROM standing_firings \
                     WHERE work_id = ? ORDER BY scheduled_at",
                )
                .bind(work.to_string())
                .fetch_all(&mut connection)
                .await
                .unwrap()
            }
            #[cfg(feature = "postgres")]
            Self::Postgres { _pool, space, .. } => {
                let mut tx = neha_sql::db::ScopedPgTx::begin_read(_pool, *space)
                    .await
                    .unwrap();
                let rows = sqlx::query(
                    "SELECT scheduled_at, seq FROM standing_firings \
                     WHERE space_id = $1 AND work_id = $2 ORDER BY scheduled_at",
                )
                .bind(*space.as_uuid())
                .bind(work.to_string())
                .fetch_all(tx.conn_mut())
                .await
                .unwrap();
                rows.iter()
                    .map(|row| (row.get("scheduled_at"), row.get("seq")))
                    .collect()
            }
        }
    }

    async fn shutdown(self) {
        match self {
            Self::Sqlite { projected, .. } => projected.checkpoint().await.unwrap(),
            #[cfg(feature = "postgres")]
            Self::Postgres { projected, .. } => projected.checkpoint().await.unwrap(),
        }
    }
}

struct User {
    account: Account,
    session: Session,
    token: String,
}

async fn join(fixture: &Fixture, name: &str) -> User {
    let body = crate::server::test_support::sign_in(fixture.running(), name).await;
    let account: Account = serde_json::from_value(body["account"].clone()).unwrap();
    let token = body["token"].as_str().unwrap().to_owned();
    let session = Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: Some(crate::identity::DelegatedCredentialSource::HostSession),
        channel_kind: None,
    };
    User {
        account,
        session,
        token,
    }
}

async fn owner(fixture: &Fixture) -> User {
    join(fixture, "Ada").await
}

async fn member(fixture: &Fixture, owner: &User) -> User {
    let _ = owner;
    join(fixture, "Grace").await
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
                    description: None,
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

async fn add_automation(fixture: &Fixture, base: &Base, conversation: Id) -> Id {
    let work = Id::new();
    fixture
        .append(
            vec![
                draft(
                    EventKind::AutomationAdded,
                    Author::Bot(base.bot),
                    json!({
                        "work": work,
                        "bot": base.bot,
                        "conversation": conversation,
                        "creator": base.owner.account.id,
                        "name": "History",
                        "trigger": {"kind": "schedule", "every_seconds": 300},
                        "prompt": "check",
                        "time_zone": "UTC"
                    }),
                )
                .acting(base.owner.account.id),
            ],
            Some(Timestamp::from_microseconds(NOW_MICROS).unwrap()),
        )
        .await;
    work
}

struct ProjectionBase {
    owner: Id,
    bot: Id,
    chat: Id,
    message: Id,
}

async fn projection_base(fixture: &ProjectionFixture) -> ProjectionBase {
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    fixture
        .append(
            AppendRequest::new(
                Id::new(),
                "automation-history:setup".to_owned(),
                vec![
                    draft(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    draft(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner,
                               "kind": "hosted", "workspace": "/tmp/workspace"}),
                    ),
                    draft(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Scout",
                               "computer": computer, "chat": chat}),
                    ),
                    draft(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    draft(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": message, "chat": chat, "text": "anchor"}),
                    ),
                ],
            )
            .with_at(Timestamp::from_microseconds(NOW_MICROS).unwrap()),
        )
        .await;
    ProjectionBase {
        owner,
        bot,
        chat,
        message,
    }
}

async fn add_projected_automation(fixture: &ProjectionFixture, base: &ProjectionBase) -> Id {
    let work = Id::new();
    fixture
        .append(
            AppendRequest::new(
                Id::new(),
                "automation-history:add".to_owned(),
                vec![
                    draft(
                        EventKind::AutomationAdded,
                        Author::Bot(base.bot),
                        json!({
                            "work": work,
                            "bot": base.bot,
                            "conversation": base.chat,
                            "creator": base.owner,
                            "name": "History",
                            "trigger": {"kind": "schedule", "every_seconds": 300},
                            "prompt": "check",
                            "time_zone": "UTC"
                        }),
                    )
                    .acting(base.owner),
                ],
            )
            .with_at(Timestamp::from_microseconds(NOW_MICROS).unwrap()),
        )
        .await;
    work
}

async fn append_projected_standing_occurrence(
    fixture: &ProjectionFixture,
    base: &ProjectionBase,
    work: Id,
    run: Id,
    scheduled_at: i64,
    fired_at: i64,
) -> Seq {
    let scheduled = Timestamp::from_microseconds(scheduled_at).unwrap();
    let events = fixture
        .append(
            AppendRequest::new(
                Id::new(),
                "automation-history:fire".to_owned(),
                vec![
                    draft(
                        EventKind::RunQueued,
                        Author::Bot(base.bot),
                        json!({
                            "run": run,
                            "chat": base.chat,
                            "bot": base.bot,
                            "command": Id::new(),
                            "message": base.message,
                            "settles_command": false,
                            "origin": "automation",
                            "automation": work,
                            "automation_scheduled_at": scheduled
                        }),
                    )
                    .acting(base.owner),
                    draft(
                        EventKind::AutomationFired,
                        Author::Bot(base.bot),
                        json!({
                            "work": work,
                            "scheduled_at": scheduled,
                            "outcome": {"kind": "started", "run": run}
                        }),
                    )
                    .acting(base.owner),
                ],
            )
            .with_at(Timestamp::from_microseconds(fired_at).unwrap()),
        )
        .await;
    events.last().expect("the firing event").seq
}

async fn finish_projected_standing_run(
    fixture: &ProjectionFixture,
    base: &ProjectionBase,
    run: Id,
    finished_at: i64,
) {
    fixture
        .append(
            AppendRequest::new(
                Id::new(),
                "automation-history:finish".to_owned(),
                vec![
                    draft(
                        EventKind::RunFinished,
                        Author::Bot(base.bot),
                        json!({"run": run, "status": "succeeded", "reply": null,
                           "usage": null, "error": null}),
                    )
                    .acting(base.owner),
                ],
            )
            .with_at(Timestamp::from_microseconds(finished_at).unwrap()),
        )
        .await;
}

async fn automation_history_projection_contract(fixture: &ProjectionFixture) {
    let base = projection_base(fixture).await;
    let work = add_projected_automation(fixture, &base).await;
    let empty_work = add_projected_automation(fixture, &base).await;
    assert!(
        fixture
            .reader()
            .automation_history(empty_work, 20)
            .await
            .unwrap()
            .expect("an empty projected history is complete")
            .is_empty()
    );

    let first_run = Id::new();
    let second_run = Id::new();
    let first_scheduled = NOW_MICROS + 300_000_000;
    let second_scheduled = NOW_MICROS + 600_000_000;
    let first_fired = NOW_MICROS + 800_000_000;
    let second_fired = NOW_MICROS + 700_000_000;
    let first_seq = append_projected_standing_occurrence(
        fixture,
        &base,
        work,
        first_run,
        first_scheduled,
        first_fired,
    )
    .await;
    let second_seq = append_projected_standing_occurrence(
        fixture,
        &base,
        work,
        second_run,
        second_scheduled,
        second_fired,
    )
    .await;
    finish_projected_standing_run(fixture, &base, second_run, NOW_MICROS + 900_000_000).await;
    finish_projected_standing_run(fixture, &base, first_run, NOW_MICROS + 1_000_000_000).await;

    assert_eq!(
        fixture.automation_firing_seqs(work).await,
        vec![
            (first_scheduled, Some(first_seq.as_i64())),
            (second_scheduled, Some(second_seq.as_i64()))
        ],
        "status updates preserve each firing's original record sequence"
    );
    let projected = fixture
        .reader()
        .automation_history(work, 20)
        .await
        .unwrap()
        .expect("new firing rows have record order");
    assert_eq!(projected.len(), 2);
    assert_eq!(
        projected[0].outcome,
        neha::record::AutomationOutcome::Started {
            run: second_run,
            check: None
        }
    );
    assert_eq!(projected[0].run_status, Some(RunStatus::Succeeded));
    assert_eq!(projected[0].fired_at.as_microseconds(), second_fired);
    assert_eq!(
        projected[1].outcome,
        neha::record::AutomationOutcome::Started {
            run: first_run,
            check: None
        }
    );
    assert_eq!(projected[1].run_status, Some(RunStatus::Succeeded));
    assert_eq!(projected[1].fired_at.as_microseconds(), first_fired);
    let newest = fixture
        .reader()
        .automation_history(work, 1)
        .await
        .unwrap()
        .expect("a limited projected history is complete");
    assert_eq!(newest.len(), 1);
    assert_eq!(
        newest[0].outcome,
        neha::record::AutomationOutcome::Started {
            run: second_run,
            check: None
        }
    );

    fixture
        .set_standing_firing_seq(work, first_scheduled, None)
        .await;
    assert!(
        fixture
            .reader()
            .automation_history(work, 1)
            .await
            .unwrap()
            .is_none(),
        "one legacy row outside the limit still makes mixed ordering unsafe"
    );
}

/// Writes no RunQueued/RunFinished, so a live server has no Run to consume.
async fn append_command_standing_firing(
    fixture: &Fixture,
    base: &Base,
    work: Id,
    scheduled_at: i64,
) {
    let scheduled = Timestamp::from_microseconds(scheduled_at).unwrap();
    fixture
        .append(
            vec![
                draft(
                    EventKind::AutomationFired,
                    Author::Bot(base.bot),
                    json!({
                    "work": work,
                    "scheduled_at": scheduled,
                    "outcome": {"kind": "skipped", "reason": "paused"}
                    }),
                )
                .acting(base.owner.account.id),
            ],
            Some(Timestamp::from_microseconds(NOW_MICROS).unwrap()),
        )
        .await;
}

async fn automation_history_command_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    let work = add_automation(fixture, &base, base.chat).await;
    let empty_work = add_automation(fixture, &base, base.chat).await;
    assert!(
        fixture
            .command_ok(
                &base.owner,
                CommandCall::AutomationHistory {
                    work: empty_work,
                    limit: None
                },
            )
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let missing = fixture
        .command(
            &base.owner,
            CommandCall::AutomationHistory {
                work: Id::new(),
                limit: None,
            },
        )
        .await
        .err()
        .expect("missing Automation is not found");
    assert_eq!(missing.code(), ErrorCode::NotFound);
    let forbidden = fixture
        .command(
            &base.member,
            CommandCall::AutomationHistory { work, limit: None },
        )
        .await
        .err()
        .expect("a private Chat reader cannot read Automation history");
    assert_eq!(forbidden.code(), ErrorCode::NotFound);

    let group_work = add_automation(fixture, &base, base.group).await;
    let scheduled = NOW_MICROS + 300_000_000;
    append_command_standing_firing(fixture, &base, group_work, scheduled).await;
    fixture
        .set_standing_firing_details(group_work, scheduled)
        .await;
    let owner_history = fixture
        .command_ok(
            &base.owner,
            CommandCall::AutomationHistory {
                work: group_work,
                limit: None,
            },
        )
        .await;
    assert_eq!(owner_history[0]["run_status"], "failed");
    assert_eq!(owner_history[0]["run_error"], "private run failure");
    let member_history = fixture
        .command_ok(
            &base.member,
            CommandCall::AutomationHistory {
                work: group_work,
                limit: None,
            },
        )
        .await;
    assert!(member_history[0].get("run_status").is_none());
    assert!(member_history[0].get("run_error").is_none());
    assert!(member_history[0]["outcome"].is_object());

    fixture.corrupt_standing_firing(group_work, scheduled).await;
    let error = fixture
        .command(
            &base.owner,
            CommandCall::AutomationHistory {
                work: group_work,
                limit: None,
            },
        )
        .await
        .err()
        .expect("malformed projected history is an error");
    assert_eq!(error.code(), ErrorCode::Internal);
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

async fn bot_file_get(fixture: &Fixture, token: &str, file: Id) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{}/api/bot/files/{file}", fixture.running().url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

async fn create_task(
    fixture: &Fixture,
    base: &Base,
    text: &str,
    tags: Vec<String>,
    needs: Vec<Id>,
) -> Id {
    serde_json::from_value(
        fixture
            .command_ok(
                &base.owner,
                CommandCall::TaskCreate {
                    group: base.group,
                    title: None,
                    text: text.to_owned(),
                    state: None,
                    start_run: None,
                    assignee: Some(base.bot),
                    tags,
                    needs,
                    file_ids: None,
                    source_chat: None,
                },
            )
            .await["task"]
            .clone(),
    )
    .unwrap()
}

async fn change_task_state(
    fixture: &Fixture,
    base: &Base,
    task: Id,
    state: neha::record::TaskState,
) {
    let run = Id::new();
    let mut drafts = vec![draft(
        EventKind::TaskStateChanged,
        Author::User(base.owner.account.id),
        json!({"task": task, "state": "claimed", "run": run, "bot": base.bot,
               "by": base.owner.account.id, "reason": null}),
    )];
    if state != neha::record::TaskState::Claimed {
        let (run, bot) = if state == neha::record::TaskState::Blocked {
            (Some(run), Some(base.bot))
        } else {
            (None, None)
        };
        drafts.push(draft(
            EventKind::TaskStateChanged,
            Author::User(base.owner.account.id),
            json!({"task": task, "state": state, "run": run, "bot": bot,
                   "by": base.owner.account.id, "reason": null}),
        ));
    }
    fixture.append(drafts, None).await;
}

async fn board_readers_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    // The Board scheduler reads the projection's active-Run lanes, so record
    // enough active Runs in distinct Threads to fill `max_concurrent_runs_per_bot`
    // and keep assigned Group Tasks `ready` while checking the readers and
    // scheduler contract.
    let mut busy_drafts = Vec::new();
    let mut busy_runs = Vec::new();
    for slot in 0..neha::config::LimitsConfig::default().max_concurrent_runs_per_bot {
        let msg = Id::new();
        let active = Id::new();
        busy_runs.push(active);
        busy_drafts.push(draft(
            EventKind::MessageAdded,
            Author::User(base.owner.account.id),
            json!({"message": msg, "chat": base.group, "text": format!("busy {slot}")}),
        ));
        busy_drafts.push(
            draft(
                EventKind::RunQueued,
                Author::Bot(base.bot),
                json!({
                    "run": active,
                    "chat": base.group,
                    "bot": base.bot,
                    "command": active,
                    "message": msg,
                    "settles_command": false,
                }),
            )
            .acting(base.owner.account.id),
        );
    }
    fixture.append(busy_drafts, None).await;
    let active = busy_runs[0];
    let root = Id::new();
    let reply = Id::new();
    fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": root, "chat": base.group, "text": "promote me"}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": reply, "chat": base.group, "text": "reply",
                           "reply_to": root}),
                ),
            ],
            None,
        )
        .await;
    // Hot State retains no Message history; TaskPromote reads SQL.
    let promoted: Id = serde_json::from_value(
        fixture
            .command_ok(
                &base.owner,
                CommandCall::TaskPromote {
                    message: root,
                    board: None,
                    title: None,
                    state: None,
                    assignee: Some(base.bot),
                    tags: vec!["ops".to_owned()],
                    needs: Vec::new(),
                },
            )
            .await["task"]
            .clone(),
    )
    .unwrap();
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::TaskPromote {
                    message: reply,
                    board: None,
                    title: None,
                    state: None,
                    assignee: Some(base.bot),
                    tags: Vec::new(),
                    needs: Vec::new(),
                },
            )
            .await
            .is_err()
    );

    // SQL supplies the Task row directly.
    let listed = fixture
        .command_ok(
            &base.owner,
            CommandCall::TaskList {
                group: Some(base.group),
                board: None,
                after_task: None,
                limit: None,
            },
        )
        .await;
    let projected = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task"] == json!(promoted))
        .unwrap();
    assert_eq!(projected["tags"], json!(["ops"]));
    assert_eq!(projected["state"], "ready");
    let shown = fixture
        .command_ok(&base.owner, CommandCall::TaskShow { task: promoted })
        .await;
    assert_eq!(shown["tags"], json!(["ops"]));
    assert_eq!(shown["state"], "ready");
    assert_eq!(shown["root_message"], json!(root));
    assert_eq!(shown["thread"], json!(root));
    let bot_list = {
        let running = fixture.running();
        let context = running.command_context();
        crate::commands::board::list_from_bot(
            context.store(),
            running.test_fields().state,
            base.group,
            base.owner.account.id,
        )
        .await
        .unwrap()
    };
    assert_eq!(bot_list[0]["tags"], json!(["ops"]));
    assert_eq!(bot_list[0]["state"], "ready");
    let projected_task = fixture
        .reader()
        .task_by_id(promoted)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(projected_task.tags, vec!["ops".to_owned()]);
    let ready = create_task(fixture, &base, "ready", vec!["ops".to_owned()], Vec::new()).await;
    let waiting = create_task(
        fixture,
        &base,
        "waiting",
        vec!["other".to_owned()],
        vec![ready],
    )
    .await;
    let blocked = create_task(
        fixture,
        &base,
        "blocked",
        vec!["ops".to_owned()],
        Vec::new(),
    )
    .await;
    let completed = create_task(
        fixture,
        &base,
        "completed",
        vec!["ops".to_owned()],
        Vec::new(),
    )
    .await;
    let failed = create_task(fixture, &base, "failed", vec!["ops".to_owned()], Vec::new()).await;
    let claimed = create_task(
        fixture,
        &base,
        "claimed",
        vec!["ops".to_owned()],
        Vec::new(),
    )
    .await;
    change_task_state(fixture, &base, blocked, neha::record::TaskState::Blocked).await;
    change_task_state(
        fixture,
        &base,
        completed,
        neha::record::TaskState::Completed,
    )
    .await;
    change_task_state(fixture, &base, failed, neha::record::TaskState::Failed).await;
    change_task_state(fixture, &base, claimed, neha::record::TaskState::Claimed).await;
    let canceled = create_task(
        fixture,
        &base,
        "canceled",
        vec!["ops".to_owned()],
        Vec::new(),
    )
    .await;
    fixture
        .command_ok(&base.owner, CommandCall::TaskCancel { task: canceled })
        .await;

    let mut ready_ids = fixture
        .reader()
        .tasks_for_groups(&[base.group], true)
        .await
        .unwrap()
        .into_iter()
        .map(|task| task.task)
        .collect::<Vec<_>>();
    ready_ids.sort_unstable();
    let mut expected = vec![promoted, ready];
    expected.sort_unstable();
    assert_eq!(ready_ids, expected);
    assert!(!ready_ids.contains(&waiting));
    for terminal in [blocked, completed, failed, claimed, canceled] {
        assert!(!ready_ids.contains(&terminal));
    }

    let all = fixture
        .command_ok(
            &base.owner,
            CommandCall::TaskList {
                group: Some(base.group),
                board: None,
                after_task: None,
                limit: None,
            },
        )
        .await;
    let mut expected_tasks = fixture
        .reader()
        .tasks_for_groups(&[base.group], false)
        .await
        .unwrap();
    expected_tasks.sort_by_key(|task| (task.created, task.task));
    assert_eq!(
        all.as_array()
            .unwrap()
            .iter()
            .map(|task| task["task"].clone())
            .collect::<Vec<_>>(),
        expected_tasks
            .into_iter()
            .map(|task| json!(task.task))
            .collect::<Vec<_>>()
    );

    let board: Id = serde_json::from_value(
        fixture
            .command_ok(
                &base.owner,
                CommandCall::BoardCreate {
                    description: None,
                    name: "Ops".to_owned(),
                    users: vec![base.member.account.id],
                    bots: Vec::new(),
                    public: false,
                    claimants: vec![base.bot],
                    tags: vec!["ops".to_owned()],
                },
            )
            .await["board"]
            .clone(),
    )
    .unwrap();
    // Replay the attachment event to preserve the legacy scheduling contract.
    fixture
        .append(
            vec![draft(
                EventKind::GroupBoardSet,
                Author::User(base.owner.account.id),
                json!({"group": base.group, "board": board}),
            )],
            None,
        )
        .await;
    let context = fixture.running().command_context();
    assert!(
        crate::commands::schedule_container(
            context.store(),
            context.state(),
            context.locks().groups(),
            context.runs(),
            base.group,
            context.config().limits.max_concurrent_runs_per_bot,
        )
        .await
        .unwrap()
        .is_empty()
    );
    for task in &ready_ids {
        assert!(
            fixture
                .reader()
                .task_by_id(*task)
                .await
                .unwrap()
                .unwrap()
                .active_run
                .is_none(),
            "an active Hot Run keeps every ready Task unclaimed"
        );
    }
    let by_board = fixture
        .command_ok(
            &base.member,
            CommandCall::TaskList {
                group: None,
                board: Some(board),
                after_task: None,
                limit: None,
            },
        )
        .await;
    let by_board = by_board.as_array().unwrap();
    assert_eq!(by_board.len(), 7);
    assert!(
        by_board
            .iter()
            .all(|task| task["tags"].as_array().unwrap().contains(&json!("ops")))
    );
    assert!(by_board.iter().any(|task| task["task"] == json!(completed)));
    assert!(by_board.iter().any(|task| task["task"] == json!(canceled)));

    fixture
        .append(
            vec![
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({
                        "run": active,
                        "status": "cancelled",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(base.owner.account.id),
            ],
            None,
        )
        .await;
    let context = fixture.running().command_context();
    let queued = crate::commands::schedule_container(
        context.store(),
        context.state(),
        context.locks().groups(),
        context.runs(),
        base.group,
        context.config().limits.max_concurrent_runs_per_bot,
    )
    .await
    .unwrap();
    assert_eq!(queued, vec![base.bot]);
    let first = ready_ids[0];
    let after = fixture.reader().task_by_id(first).await.unwrap().unwrap();
    assert_eq!(after.state, neha::record::TaskState::Claimed);
    assert!(after.active_run.is_some());
    let second = ready_ids[1];
    let after = fixture.reader().task_by_id(second).await.unwrap().unwrap();
    assert_eq!(after.state, neha::record::TaskState::Ready);
    assert!(after.active_run.is_none());
}

async fn bot_file_download_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    let private_file = add_file(
        fixture,
        &base,
        base.chat,
        Author::User(base.owner.account.id),
        "private.bin",
        b"private bytes",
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
    let private_run =
        fixture
            .running()
            .queue_run_for_test(base.bot, base.chat, base.owner.account.id);
    let private_token = fixture
        .running()
        .issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: None,
            bot: base.bot,
            chat: base.chat,
            run: private_run,
            acting: base.owner.account.id,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
    let response = bot_file_get(fixture, &private_token, private_file).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap(), b"private bytes".as_slice());
    assert_eq!(
        bot_file_get(fixture, &private_token, group_file)
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "a Bot token cannot cross token.chat"
    );
    assert_eq!(
        bot_file_get(fixture, &private_token, Id::new())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        http_get(fixture, &base.owner, &format!("/api/files/{private_file}"))
            .await
            .status(),
        StatusCode::OK,
        "the User File route stays on its existing SQL read"
    );

    let group_run =
        fixture
            .running()
            .queue_run_for_test(base.bot, base.group, base.owner.account.id);
    let group_token = fixture
        .running()
        .issue_bot_token_for_test(neha_record::state::BotToken {
            subagent: None,
            bot: base.bot,
            chat: base.group,
            run: group_run,
            acting: base.owner.account.id,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
    let response = bot_file_get(fixture, &group_token, group_file).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.unwrap(), b"group bytes".as_slice());
    fixture.running().finish_run_for_test(group_run);
    fixture
        .command_ok(&base.owner, CommandCall::GroupDelete { group: base.group })
        .await;
    assert_eq!(
        http_get(fixture, &base.member, &format!("/api/files/{group_file}"))
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "a deleted Group closes the retained File's Hot ACL"
    );

    fixture.running().finish_run_for_test(private_run);
    fixture
        .command_ok(&base.owner, CommandCall::BotDelete { bot: base.bot })
        .await;
    assert_eq!(
        bot_file_get(fixture, &private_token, private_file)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        http_get(fixture, &base.owner, &format!("/api/files/{private_file}"))
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "deleting the Bot removes its private Chat and File"
    );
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
                before_seq: None,
                limit: None,
                message: None,
            },
        )
        .await;
    let messages = messages["messages"].as_array().unwrap();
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
                before_seq: None,
                limit: None,
                message: None,
            },
        )
        .await;
    assert_eq!(after["messages"].as_array().unwrap().len(), 1);
    assert_eq!(after["messages"][0]["id"], json!(second));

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
        run.thread_id = Some(root);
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
                before_seq: None,
                limit: None,
                roots_only: false,
                message: None,
            },
        )
        .await;
    let thread_messages = thread_messages["messages"].as_array().unwrap();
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
                before_seq: None,
                limit: None,
                roots_only: false,
                message: None,
            },
        )
        .await;
    assert_eq!(from_thread["messages"].as_array().unwrap().len(), 1);
    assert_eq!(from_thread["messages"][0]["id"], json!(reply));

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
        .command_ok(
            &base.owner,
            CommandCall::FileList {
                chat: base.chat,
                before_seq: None,
                limit: None,
            },
        )
        .await;
    assert_eq!(files[0]["id"], json!(chat_file));
    assert_eq!(files[1]["id"], json!(bot_file));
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
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(
                &base.member,
                CommandCall::FileList {
                    chat: base.group,
                    before_seq: None,
                    limit: None,
                },
            )
            .await
            .is_err()
    );
}

fn search_args(query: &str) -> Search {
    Search {
        query: query.to_owned(),
        chat: None,
        bot: None,
        file: false,
        since: None,
        until: None,
        older: false,
        before: None,
    }
}

fn search_group<'a>(answer: &'a Value, kind: &str) -> Option<&'a Value> {
    answer["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["kind"] == kind)
}

fn search_ids(answer: &Value, kind: &str) -> Vec<Id> {
    search_group(answer, kind)
        .map(|group| {
            group["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|result| serde_json::from_value(result["id"].clone()).unwrap())
                .collect()
        })
        .unwrap_or_default()
}

async fn search_value(fixture: &Fixture, user: &User, arguments: Search) -> Value {
    fixture
        .command_ok(user, CommandCall::Search(arguments))
        .await
}

async fn socket_search(fixture: &Fixture, user: &User, arguments: Search) -> Value {
    use futures_util::{SinkExt as _, StreamExt as _};
    use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let mut request = format!("ws://{}/api/socket", fixture.running().addr)
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", user.token).parse().unwrap(),
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let hello = tokio::time::timeout(std::time::Duration::from_secs(10), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(hello, Message::Text(_)), "{hello:?}");
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command: CommandCall::Search(arguments),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        let message = tokio::time::timeout(std::time::Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        match serde_json::from_str::<ServerFrame>(text.as_str()).unwrap() {
            ServerFrame::Confirmed { result, .. } => return result,
            ServerFrame::Error { message, .. } => panic!("socket search failed: {message}"),
            ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. }
            | ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected search frame: {other:?}"),
        }
    }
}

async fn search_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    let nul_message = Id::new();
    if matches!(fixture, Fixture::Sqlite { .. }) {
        let appended = fixture
            .running()
            .append_for_test(AppendRequest::new(
                Id::new(),
                "nul-message",
                vec![draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": nul_message, "chat": base.chat, "text": "before\0after"}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(appended.events.len(), 1);
        for query in ["before", "after"] {
            assert_eq!(
                search_ids(
                    &search_value(fixture, &base.owner, search_args(query)).await,
                    "message"
                ),
                [nul_message],
                "legacy NUL text is searchable through its normalized projection"
            );
        }
        assert!(
            search_group(
                &search_value(fixture, &base.owner, search_args("before after")).await,
                "message"
            )
            .is_none(),
            "the sentinel must not make a legacy NUL match an ordinary space"
        );
        let history = fixture
            .command_ok(
                &base.owner,
                CommandCall::ChatRead {
                    chat: base.chat,
                    from: None,
                    before_seq: None,
                    limit: None,
                    message: None,
                },
            )
            .await;
        assert!(
            history["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| {
                    message["id"] == json!(nul_message) && message["text"] == json!("before\0after")
                }),
            "normalization preserves the original Message text"
        );
    }
    let error = fixture
        .command(
            &base.owner,
            CommandCall::MessageSend(neha::surface::MessageSend {
                chat: base.chat,
                text: "before\0after".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await
        .err()
        .expect("a NUL Message send is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    let error = fixture
        .command(
            &base.owner,
            CommandCall::Search(search_args("before\0after")),
        )
        .await
        .err()
        .expect("a NUL search query is refused");
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    let error = fixture
        .running()
        .append_for_test(AppendRequest::new(
            Id::new(),
            "nul-file-name",
            vec![draft(
                EventKind::FileAdded,
                Author::User(base.owner.account.id),
                json!({
                    "file": Id::new(),
                    "chat": base.chat,
                    "name": "before\0after.txt",
                    "media_type": "text/plain",
                    "size": 1,
                    "sha256": "a".repeat(64),
                }),
            )],
        ))
        .await
        .unwrap_err();
    assert!(matches!(&error, StoreError::InvalidEvent(_)), "{error}");
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::Search(search_args(&"a".repeat(257))),
            )
            .await
            .is_err(),
        "a query over the established byte cap is refused"
    );
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::Search(Search {
                    since: Some(Timestamp::from_microseconds(NOW_MICROS + 1).unwrap()),
                    until: Some(Timestamp::from_microseconds(NOW_MICROS).unwrap()),
                    ..search_args("range")
                }),
            )
            .await
            .is_err(),
        "a backwards time range is refused"
    );
    let older = Timestamp::from_microseconds(NOW_MICROS - 100).unwrap();
    let now = Timestamp::from_microseconds(NOW_MICROS).unwrap();
    let newer = Timestamp::from_microseconds(NOW_MICROS + 100).unwrap();
    let mut drafts = Vec::new();
    let mut messages = std::collections::HashMap::new();
    for (name, text) in [
        ("one", "x"),
        ("two", "xy"),
        ("case", "Alpha abc"),
        ("unicode_case", "Grüße"),
        ("cjk_one", "中"),
        ("cjk_two", "中文"),
        ("cjk_three", "中文测"),
        ("literal", "literal %_\\ and \"quoted\""),
    ] {
        let message = Id::new();
        drafts.push(draft(
            EventKind::MessageAdded,
            Author::User(base.owner.account.id),
            json!({"message": message, "chat": base.chat, "text": text}),
        ));
        messages.insert(name, message);
    }
    fixture.append(drafts, Some(older)).await;
    let in_range = Id::new();
    fixture
        .append(
            vec![draft(
                EventKind::MessageAdded,
                Author::User(base.owner.account.id),
                json!({"message": in_range, "chat": base.chat, "text": "range marker"}),
            )],
            Some(now),
        )
        .await;
    let group_message = Id::new();
    fixture
        .append(
            vec![draft(
                EventKind::MessageAdded,
                Author::User(base.owner.account.id),
                json!({"message": group_message, "chat": base.group, "text": "group budget"}),
            )],
            Some(newer),
        )
        .await;

    for (query, expected) in [
        ("x", vec![messages["two"], messages["one"]]),
        ("xy", vec![messages["two"]]),
        ("ALPHA", vec![messages["case"]]),
        ("GRÜßE", vec![messages["unicode_case"]]),
        (
            "中",
            vec![
                messages["cjk_three"],
                messages["cjk_two"],
                messages["cjk_one"],
            ],
        ),
        ("中文", vec![messages["cjk_three"], messages["cjk_two"]]),
        ("中文测", vec![messages["cjk_three"]]),
        ("%", vec![messages["literal"]]),
        ("_", vec![messages["literal"]]),
        ("\\", vec![messages["literal"]]),
        ("%_\\", vec![messages["literal"]]),
        ("\"quoted\"", vec![messages["literal"]]),
    ] {
        let answer = search_value(fixture, &base.owner, search_args(query)).await;
        assert_eq!(search_ids(&answer, "message"), expected, "query {query:?}");
    }
    let ranged = Search {
        since: Some(now),
        until: Some(now),
        ..search_args("range")
    };
    assert_eq!(
        search_ids(&search_value(fixture, &base.owner, ranged).await, "message"),
        [in_range]
    );

    let special_file = add_file(
        fixture,
        &base,
        base.chat,
        Author::User(base.owner.account.id),
        "100%_report.txt",
        b"report",
    )
    .await;
    assert_eq!(
        search_ids(
            &search_value(fixture, &base.owner, search_args("%_")).await,
            "file"
        ),
        [special_file]
    );
    let carrier_file = add_file(
        fixture,
        &base,
        base.chat,
        Author::User(base.owner.account.id),
        "carrier.pdf",
        b"pdf",
    )
    .await;
    let first_carrier = Id::new();
    let second_carrier = Id::new();
    fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": first_carrier, "chat": base.chat,
                           "text": "first carrier", "file": carrier_file}),
                ),
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": second_carrier, "chat": base.chat,
                           "text": "second carrier", "file": carrier_file}),
                ),
            ],
            Some(newer),
        )
        .await;
    let carrier_answer = search_value(fixture, &base.owner, search_args("carrier")).await;
    let carrier_result = &search_group(&carrier_answer, "file").unwrap()["results"][0];
    assert_eq!(carrier_result["id"], json!(carrier_file));
    assert_eq!(carrier_result["message"], json!(first_carrier));
    assert_eq!(carrier_result["snippet"], json!("first carrier"));
    assert_ne!(first_carrier, second_carrier);
    let file_scoped = Search {
        file: true,
        ..search_args("carrier")
    };
    let file_scoped = search_value(fixture, &base.owner, file_scoped).await;
    assert_eq!(
        search_ids(&file_scoped, "message"),
        [second_carrier, first_carrier]
    );
    assert_eq!(search_ids(&file_scoped, "file"), [carrier_file]);
    let orphan_file = add_file(
        fixture,
        &base,
        base.chat,
        Author::User(base.owner.account.id),
        "orphan.txt",
        b"orphan",
    )
    .await;
    let orphan_answer = search_value(fixture, &base.owner, search_args("orphan")).await;
    let orphan_result = &search_group(&orphan_answer, "file").unwrap()["results"][0];
    assert_eq!(orphan_result["id"], json!(orphan_file));
    assert!(orphan_result["message"].is_null());

    let group_file = add_file(
        fixture,
        &base,
        base.group,
        Author::User(base.owner.account.id),
        "group-budget.txt",
        b"group",
    )
    .await;
    let member_group = search_value(fixture, &base.member, search_args("group")).await;
    assert_eq!(search_ids(&member_group, "message"), [group_message]);
    assert_eq!(search_ids(&member_group, "file"), [group_file]);
    assert_eq!(
        search_ids(
            &search_value(fixture, &base.member, search_args("readers")).await,
            "group"
        ),
        [base.group]
    );
    assert_eq!(
        search_ids(
            &search_value(fixture, &base.owner, search_args("scout")).await,
            "bot"
        ),
        [base.bot]
    );
    let chat_scoped = Search {
        chat: Some(base.chat),
        ..search_args("group")
    };
    let chat_scoped = search_value(fixture, &base.owner, chat_scoped).await;
    assert!(search_group(&chat_scoped, "message").is_none());
    assert!(search_group(&chat_scoped, "file").is_none());
    fixture
        .command_ok(
            &base.owner,
            CommandCall::GroupMemberRemove {
                group: base.group,
                member: neha::record::GroupMemberRef::User {
                    id: base.member.account.id,
                },
            },
        )
        .await;
    let removed = search_value(fixture, &base.member, search_args("group")).await;
    assert!(search_group(&removed, "message").is_none());
    assert!(search_group(&removed, "file").is_none());
    assert!(
        search_group(
            &search_value(fixture, &base.member, search_args("readers")).await,
            "group"
        )
        .is_none()
    );
    fixture
        .command_ok(&base.owner, CommandCall::GroupDelete { group: base.group })
        .await;
    let deleted = search_value(fixture, &base.owner, search_args("group")).await;
    assert!(search_group(&deleted, "message").is_none());
    assert!(search_group(&deleted, "file").is_none());

    fixture
        .command_ok(
            &base.owner,
            CommandCall::BotSharing(neha::surface::BotSharing {
                bot: base.bot,
                access: neha::record::BotAccess::Everyone,
            }),
        )
        .await;
    let opened = fixture
        .command_ok(&base.member, CommandCall::ChatOpen { bot: base.bot })
        .await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    let retained_file = add_file(
        fixture,
        &base,
        member_chat,
        Author::User(base.member.account.id),
        "retained.txt",
        b"retained",
    )
    .await;
    let retained_message = Id::new();
    fixture
        .append(
            vec![draft(
                EventKind::MessageAdded,
                Author::User(base.member.account.id),
                json!({"message": retained_message, "chat": member_chat,
                       "text": "retained note", "file": retained_file}),
            )],
            Some(newer),
        )
        .await;
    fixture
        .command_ok(
            &base.owner,
            CommandCall::BotSharing(neha::surface::BotSharing {
                bot: base.bot,
                access: neha::record::BotAccess::OwnerOnly,
            }),
        )
        .await;
    let retained = search_value(fixture, &base.member, search_args("retained")).await;
    assert_eq!(search_ids(&retained, "message"), [retained_message]);
    assert_eq!(search_ids(&retained, "file"), [retained_file]);
    let retained_bot_scope = Search {
        bot: Some(base.bot),
        ..search_args("retained")
    };
    let scoped = search_value(fixture, &base.member, retained_bot_scope).await;
    assert_eq!(search_ids(&scoped, "message"), [retained_message]);
    assert_eq!(search_ids(&scoped, "file"), [retained_file]);
    assert!(
        search_group(
            &search_value(
                fixture,
                &base.member,
                Search {
                    bot: Some(base.bot),
                    ..search_args("scout")
                },
            )
            .await,
            "bot"
        )
        .is_none()
    );

    let mut pagination = Vec::new();
    let mut drafts = Vec::new();
    for index in 0..125 {
        let message = Id::new();
        pagination.push(message);
        drafts.push(draft(
            EventKind::MessageAdded,
            Author::User(base.owner.account.id),
            json!({"message": message, "chat": base.chat,
                   "text": format!("pagination line {index}")}),
        ));
    }
    fixture.append(drafts, Some(newer)).await;
    let recent = search_value(fixture, &base.owner, search_args("pagination")).await;
    let recent_group = search_group(&recent, "message").unwrap();
    assert_eq!(recent_group["results"].as_array().unwrap().len(), 20);
    assert_eq!(recent_group["more"], json!(true));
    assert_eq!(
        search_ids(&recent, "message"),
        pagination
            .iter()
            .rev()
            .take(20)
            .copied()
            .collect::<Vec<_>>()
    );
    let widened = search_value(
        fixture,
        &base.owner,
        Search {
            older: true,
            before: None,
            ..search_args("pagination")
        },
    )
    .await;
    let widened_group = search_group(&widened, "message").unwrap();
    assert_eq!(widened_group["results"].as_array().unwrap().len(), 100);
    assert_eq!(widened_group["more"], json!(true));
    assert_eq!(
        search_ids(&widened, "message"),
        pagination
            .iter()
            .rev()
            .take(100)
            .copied()
            .collect::<Vec<_>>()
    );

    let socket_arguments = search_args("中文测");
    assert_eq!(
        socket_search(fixture, &base.owner, socket_arguments.clone()).await,
        search_value(fixture, &base.owner, socket_arguments).await,
        "the socket and command dispatcher return the same projection search"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_search_contract() {
    let fixture = Fixture::sqlite().await;
    search_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_search_trgm_contract() {
    let Some(fixture) = Fixture::postgres_isolated().await else {
        return;
    };
    let Fixture::Postgres {
        _pool,
        space,
        url,
        schema,
        ..
    } = &fixture
    else {
        unreachable!("the PostgreSQL fixture owns this assertion")
    };
    let installed: Vec<String> = sqlx::query_scalar(
        "SELECT extname FROM pg_extension WHERE extname IN ('pg_trgm', 'btree_gin') ORDER BY extname",
    )
    .fetch_all(&**_pool)
    .await
    .unwrap();
    assert_eq!(
        installed,
        vec!["btree_gin".to_owned(), "pg_trgm".to_owned()],
        "PostgreSQL search contract expects btree_gin and pg_trgm extensions"
    );
    search_contract(&fixture).await;
    {
        // Seed 3000 rows per search table inside a rolled-back admin transaction
        // and ANALYZE so PostgreSQL's real cost model chooses the GIN trigram
        // indexes with `~~` pushed into `Index Cond`.
        let admin = neha_record_sql::postgres::test_admin_pool(url, schema)
            .await
            .unwrap();
        let mut tx = admin.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO messages \
             (space_id, message_id, chat_id, author, text, text_folded, at, seq, \
              runs_json, mentions_json, all_bots, compacted) \
             SELECT $1, 'synth-msg-' || i, 'chat', '{\"user\":\"u\"}', \
                    'sample entry ' || i || ' alpha beta gamma', \
                    'sample entry ' || i || ' alpha beta gamma', i, 100000 + i, \
                    '[]', '[]', 0, 0 \
             FROM generate_series(1, 3000) AS i",
        )
        .bind(*space.as_uuid())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO files \
             (space_id, file_id, chat_id, name, name_folded, media_type, sha256, \
              size, author, at, seq) \
             SELECT $1, 'synth-file-' || i, 'chat', 'archive-' || i || '.txt', \
                    'archive-' || i || '.txt', 'text/plain', 'sha-' || i, 10, \
                    '{\"user\":\"u\"}', i, 100000 + i \
             FROM generate_series(1, 3000) AS i",
        )
        .bind(*space.as_uuid())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO file_scopes \
             (space_id, chat_id, file_id, name, name_folded, media_type, sha256, \
              size, author, at, seq) \
             SELECT $1, 'chat', 'synth-scope-' || i, 'archive-' || i || '.txt', \
                    'archive-' || i || '.txt', 'text/plain', 'sha-' || i, 10, \
                    '{\"user\":\"u\"}', i, 100000 + i \
             FROM generate_series(1, 3000) AS i",
        )
        .bind(*space.as_uuid())
        .execute(&mut *tx)
        .await
        .unwrap();
        // Flush GIN fastupdate pending lists so PostgreSQL's real cost model
        // prices the GIN tree rather than a pending-list linear scan.
        for gin_index in [
            "messages_text_trgm",
            "files_name_trgm",
            "file_scopes_name_trgm",
        ] {
            sqlx::query("SELECT gin_clean_pending_list($1::regclass)")
                .bind(gin_index)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        sqlx::query("ANALYZE messages, files, file_scopes")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(&mut *tx)
            .await
            .unwrap();
        for (index, sql) in [
            (
                "messages_text_trgm",
                "EXPLAIN (FORMAT TEXT) SELECT message_id FROM messages \
                 WHERE space_id = $1 AND text_folded LIKE '%needle%' ESCAPE '\\'",
            ),
            (
                "files_name_trgm",
                "EXPLAIN (FORMAT TEXT) SELECT file_id FROM files \
                 WHERE space_id = $1 AND name_folded LIKE '%report%' ESCAPE '\\'",
            ),
            (
                "file_scopes_name_trgm",
                "EXPLAIN (FORMAT TEXT) SELECT file_id FROM file_scopes \
                 WHERE space_id = $1 AND name_folded LIKE '%report%' ESCAPE '\\'",
            ),
        ] {
            let plan: String = sqlx::query(sql)
                .bind(*space.as_uuid())
                .fetch_all(&mut *tx)
                .await
                .unwrap()
                .iter()
                .map(|row| row.get::<String, _>("QUERY PLAN"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                plan.contains(index) && plan.contains("~~"),
                "expected PostgreSQL search plan to use {index} with trigram Index Cond:\n{plan}"
            );
        }
        tx.rollback().await.unwrap();
        admin.close().await;
    }
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown_and_drop_schema().await;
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

#[tokio::test(flavor = "multi_thread")]
async fn archiving_a_board_before_dispatch_keeps_its_existing_ready_task_unclaimed() {
    let fixture = Fixture::sqlite().await;
    let base = base(&fixture).await;
    let board = serde_json::from_value(
        fixture
            .command_ok(
                &base.owner,
                CommandCall::BoardCreate {
                    description: None,
                    name: "Dispatch".to_owned(),
                    users: vec![],
                    bots: vec![base.bot],
                    claimants: vec![base.bot],
                    tags: vec![],
                    public: false,
                },
            )
            .await["board"]
            .clone(),
    )
    .unwrap();
    // Commit a real pending Task before the scheduler sees it.
    let author = Author::User(base.owner.account.id);
    let (task, root) = (Id::new(), Id::new());
    fixture.append(vec![
        draft(EventKind::MessageAdded, author, json!({"chat":board, "message":root, "text":"pending"})),
        draft(EventKind::TaskCreated, author, json!({"task":task, "group":board, "root_message":root, "owner":base.owner.account.id, "state":"ready"})),
    ], None).await;
    fixture
        .command_ok(
            &base.owner,
            CommandCall::BoardArchive {
                board,
                archived: true,
            },
        )
        .await;
    let context = fixture.running().command_context();
    let schedule = || {
        crate::commands::schedule_container(
            context.store(),
            context.state(),
            context.locks().groups(),
            context.runs(),
            board,
            context.config().limits.max_concurrent_runs_per_bot,
        )
    };
    assert!(schedule().await.unwrap().is_empty());
    let ready = fixture.reader().task_by_id(task).await.unwrap().unwrap();
    assert_eq!(ready.state, neha::record::TaskState::Ready);
    assert!(ready.active_run.is_none());
    // Restore through the record so the very same scheduling call proves eligibility.
    fixture
        .append(
            vec![draft(
                EventKind::BoardArchived,
                author,
                json!({"board":board,"archived":false}),
            )],
            None,
        )
        .await;
    assert_eq!(schedule().await.unwrap(), vec![base.bot]);
    drop(context);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_library_and_page_access_follow_the_live_board_grants() {
    let fixture = Fixture::sqlite().await;
    let base = base(&fixture).await;
    let owner = base.owner.account.id;
    let member = base.member.account.id;
    let create = CommandCall::BoardCreate {
        description: None,
        name: "Reports".to_owned(),
        users: vec![member],
        bots: vec![base.bot],
        claimants: vec![],
        tags: vec![],
        public: false,
    };
    let board =
        serde_json::from_value(fixture.command_ok(&base.owner, create).await["board"].clone())
            .unwrap();
    let page = Id::new();
    let digest = blob(&fixture, b"<h1>page</h1>").await;
    fixture
        .append(
            vec![
        draft(EventKind::PageCreated, Author::Bot(base.bot), json!({
            "page": page, "source_chat": board, "owner": owner, "bot": base.bot, "title": "Report",
        })).acting(owner),
        draft(EventKind::PageSaved, Author::Bot(base.bot), json!({
            "page": page, "version": 1, "media_type": "text/html", "size": 13, "sha256": digest,
        })).acting(owner),
    ],
            None,
        )
        .await;
    let file = add_file(
        &fixture,
        &base,
        board,
        Author::Bot(base.bot),
        "report.txt",
        b"report",
    )
    .await;
    let library = fixture
        .command_ok(
            &base.member,
            CommandCall::BoardLibrary {
                board,
                pages_cursor: None,
                files_cursor: None,
                limit: None,
            },
        )
        .await;
    assert_eq!(library["pages"][0]["id"], json!(page));
    assert_eq!(library["files"][0]["id"], json!(file));
    let shown = fixture
        .command_ok(&base.member, CommandCall::PageShow { page })
        .await;
    assert_eq!(shown["access"], json!({"kind":"board"}));
    let share = |page, access| CommandCall::PageSharing { page, access };
    assert!(
        fixture
            .command(&base.member, share(page, PageAccess::Space))
            .await
            .is_err()
    );
    fixture
        .command_ok(&base.owner, share(page, PageAccess::OwnerOnly))
        .await;
    assert!(
        fixture
            .command(&base.member, CommandCall::PageShow { page })
            .await
            .is_err()
    );
    let restored = fixture
        .command_ok(&base.owner, share(page, PageAccess::Board))
        .await;
    assert_eq!(restored["access"], json!({"kind":"board"}));
    fixture
        .command_ok(&base.member, CommandCall::PageShow { page })
        .await;
    for source in [base.chat, base.group] {
        let other = Id::new();
        fixture
            .append(
                vec![draft(EventKind::PageCreated, Author::Bot(base.bot), json!({
            "page": other, "source_chat": source, "owner": owner, "bot": base.bot, "title": "Other",
        })).acting(owner)],
                None,
            )
            .await;
        assert!(
            fixture
                .command(&base.owner, share(other, PageAccess::Board))
                .await
                .is_err()
        );
    }
    let path = format!("/api/files/{file}");
    assert_eq!(
        http_get(&fixture, &base.member, &path).await.status(),
        StatusCode::OK
    );
    fixture
        .command_ok(
            &base.owner,
            CommandCall::BoardGrantRevoke {
                board,
                principal: neha::record::GroupPrincipal::User { id: member },
            },
        )
        .await;
    assert!(
        fixture
            .command(
                &base.member,
                CommandCall::BoardLibrary {
                    board,
                    pages_cursor: None,
                    files_cursor: None,
                    limit: None
                }
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(&base.member, CommandCall::PageShow { page })
            .await
            .is_err()
    );
    assert_eq!(
        http_get(&fixture, &base.member, &path).await.status(),
        StatusCode::NOT_FOUND
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_board_readers_contract() {
    let fixture = Fixture::sqlite().await;
    board_readers_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_board_readers_contract() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    board_readers_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_bot_file_download_contract() {
    let fixture = Fixture::sqlite().await;
    bot_file_download_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_bot_file_download_contract() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    bot_file_download_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_large_files_and_bot_invitation_cards_wait_for_the_reader_floor() {
    use crate::commands::{management::invitation_card_landing, prepare_file_stream};

    let Some(fixture) = Fixture::postgres_isolated().await else {
        return;
    };
    let Fixture::Postgres { url, schema, .. } = &fixture else {
        unreachable!()
    };
    let admin = neha_record_sql::postgres::test_admin_pool(url, schema)
        .await
        .unwrap();
    let base = base(&fixture).await;
    let owner = base.owner.account.id;
    let (bot, _) = new_bot_chat(&fixture, &base).await;
    let context = fixture.running().command_context();
    let quota = context.file_quota();
    let limit = 32 * 1024 * 1024;

    sqlx::query("UPDATE neha_schema SET min_reader_version = 74")
        .execute(&admin)
        .await
        .unwrap();
    assert!(quota.reserve(context.store(), limit).await.is_ok());
    let known = quota.reserve(context.store(), limit + 1).await.unwrap_err();
    assert_eq!(known.code(), ErrorCode::Unavailable);
    let stream = futures_util::stream::iter([Ok(bytes::Bytes::from(vec![0; limit as usize + 1]))]);
    let streamed = prepare_file_stream(
        &context,
        owner,
        base.chat,
        "test.bin".to_owned(),
        "application/octet-stream".to_owned(),
        stream,
    )
    .await
    .unwrap_err();
    assert_eq!(streamed.code(), ErrorCode::Unavailable);
    assert!(
        invitation_card_landing(&fixture.running().server.plane, owner, "group", base.group)
            .await
            .is_ok()
    );
    let card = invitation_card_landing(&fixture.running().server.plane, owner, "bot", bot)
        .await
        .unwrap_err();
    assert_eq!(card.code(), ErrorCode::Unavailable);

    sqlx::query("UPDATE neha_schema SET min_reader_version = 75")
        .execute(&admin)
        .await
        .unwrap();
    assert!(quota.reserve(context.store(), limit + 1).await.is_ok());
    assert!(
        invitation_card_landing(&fixture.running().server.plane, owner, "bot", bot)
            .await
            .is_ok()
    );
    drop(context);
    admin.close().await;
    fixture.shutdown_and_drop_schema().await;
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

#[allow(clippy::too_many_arguments)]
async fn subagent_run(
    fixture: &Fixture,
    base: &Base,
    parent: Id,
    subagent: Id,
    status: RunStatus,
    result: Option<&str>,
    error: Option<&str>,
    at: Timestamp,
) -> Id {
    let run = Id::new();
    let mut drafts = vec![
        draft(
            EventKind::RunQueued,
            Author::Bot(base.bot),
            json!({"run": run, "chat": base.chat, "bot": base.bot,
                   "command": Id::new(), "message": base.message,
                   "settles_command": false, "origin": "subagent",
                   "subagent": subagent, "subagent_title": "Research",
                   "subagent_parent": parent, "input": "Find X"}),
        )
        .acting(base.owner.account.id),
        draft(
            EventKind::RunStarted,
            Author::Bot(base.bot),
            json!({"run": run, "chat": base.chat, "bot": base.bot,
                   "command": Id::new(), "message": base.message,
                   "subagent": subagent}),
        )
        .acting(base.owner.account.id),
    ];
    if let Some(result) = result {
        drafts.push(
            draft(
                EventKind::RunReply,
                Author::Bot(base.bot),
                json!({"run": run, "step": 1, "content": result, "calls": [], "usage": null}),
            )
            .acting(base.owner.account.id),
        );
        drafts.push(
            draft(
                EventKind::RunStep,
                Author::Bot(base.bot),
                json!({"run": run, "step": 1, "tool_calls": 0}),
            )
            .acting(base.owner.account.id),
        );
    }
    if !status.is_active() {
        drafts.push(
            draft(
                EventKind::RunFinished,
                Author::Bot(base.bot),
                json!({"run": run, "status": status, "reply": null,
                       "usage": null, "error": error}),
            )
            .acting(base.owner.account.id),
        );
    }
    fixture.append(drafts, Some(at)).await;
    run
}

async fn group_image_contract(fixture: &Fixture, base: &Base) {
    let group: Id = serde_json::from_value(
        fixture
            .command_ok(
                &base.owner,
                CommandCall::GroupCreate(GroupCreate {
                    description: None,
                    name: "Images".to_owned(),
                    users: vec![base.member.account.id],
                    bots: vec![base.bot],
                    public: false,
                }),
            )
            .await["group"]
            .clone(),
    )
    .unwrap();
    let message = Id::new();
    let run = Id::new();
    let action = Id::new();
    let image = blob(fixture, b"group terminal image").await;
    fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.owner.account.id),
                    json!({"message": message, "chat": group, "text": "capture"}),
                ),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({"run": run, "chat": group, "bot": base.bot,
                           "command": Id::new(), "message": message,
                           "settles_command": false}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunStarted,
                    Author::Bot(base.bot),
                    json!({"run": run, "chat": group, "bot": base.bot,
                           "command": Id::new(), "message": message}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::ActionStarted,
                    Author::Bot(base.bot),
                    json!({"run": run, "step": 1, "action": action,
                           "tool": "screenshot", "arguments": {}}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::ActionFinished,
                    Author::Bot(base.bot),
                    json!({"run": run, "step": 1, "action": action,
                           "tool": "screenshot", "status": "succeeded",
                           "output": "ok", "image": image}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({"run": run, "status": "succeeded", "reply": null,
                           "usage": null, "error": null}),
                )
                .acting(base.owner.account.id),
            ],
            None,
        )
        .await;
    fixture
        .running()
        .test_fields()
        .state
        .write()
        .unwrap()
        .runs
        .remove(&run);
    let path = format!("/api/runs/{run}/actions/{action}/image");
    let picture = http_get(fixture, &base.owner, &path).await;
    assert_eq!(picture.status(), StatusCode::OK);
    assert_eq!(
        picture.bytes().await.unwrap(),
        b"group terminal image".as_slice()
    );
    assert_eq!(
        http_get(fixture, &base.member, &path).await.status(),
        StatusCode::NOT_FOUND,
        "a Group reader cannot read another User's action picture"
    );
    fixture
        .append(
            vec![draft(
                EventKind::GroupDeleted,
                Author::User(base.owner.account.id),
                json!({"group": group, "deleted_by": base.owner.account.id,
                       "members": [base.owner.account.id, base.member.account.id]}),
            )],
            None,
        )
        .await;
    assert_eq!(
        http_get(fixture, &base.owner, &path).await.status(),
        StatusCode::NOT_FOUND,
        "a deleted Group closes its terminal picture history"
    );
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::RunList(RunList {
                    chat: Some(group),
                    ..RunList::default()
                }),
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::SubagentList {
                    chat: group,
                    limit: None,
                },
            )
            .await
            .is_err()
    );
}

async fn subagent_contract(fixture: &Fixture, base: &Base) {
    let now = Timestamp::from_microseconds(NOW_MICROS).unwrap();
    let parent = terminal_run(
        fixture,
        base,
        RunStatus::Succeeded,
        neha::usage::Usage::default(),
        now,
        None,
    )
    .await;
    let answered = Id::new();
    subagent_run(
        fixture,
        base,
        parent,
        answered,
        RunStatus::Succeeded,
        Some("first"),
        None,
        now,
    )
    .await;
    let latest = subagent_run(
        fixture,
        base,
        parent,
        answered,
        RunStatus::Succeeded,
        Some("answer"),
        None,
        now,
    )
    .await;
    let failed = Id::new();
    let failed_run = subagent_run(
        fixture,
        base,
        parent,
        failed,
        RunStatus::Failed,
        None,
        Some("boom"),
        now,
    )
    .await;
    {
        let mut state = fixture.running().test_fields().state.write().unwrap();
        state.runs.remove(&latest);
        state.runs.remove(&failed_run);
    }
    let active = Id::new();
    let active_run = subagent_run(
        fixture,
        base,
        parent,
        active,
        RunStatus::Running,
        None,
        None,
        now,
    )
    .await;
    let listed = fixture
        .command_ok(
            &base.owner,
            CommandCall::SubagentList {
                chat: base.chat,
                limit: None,
            },
        )
        .await;
    let item = listed["subagents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["subagent"] == json!(answered))
        .unwrap();
    assert_eq!(item["runs"], json!(2));
    assert_eq!(item["status"], json!("succeeded"));
    assert_eq!(item["can_stop"], json!(true));
    let shown = fixture
        .command_ok(
            &base.owner,
            CommandCall::SubagentShow { subagent: answered },
        )
        .await;
    assert_eq!(shown["run"], json!(latest));
    assert_eq!(shown["output"], json!("answer"));
    assert_eq!(shown["steps"], json!(1));
    let failed = fixture
        .command_ok(&base.owner, CommandCall::SubagentShow { subagent: failed })
        .await;
    assert_eq!(failed["error"], json!("boom"));
    assert!(failed["output"].is_null());
    assert!(
        fixture
            .command(
                &base.member,
                CommandCall::SubagentShow { subagent: answered },
            )
            .await
            .is_err()
    );
    let stopped = fixture
        .command_ok(&base.owner, CommandCall::SubagentStop { subagent: active })
        .await;
    assert_eq!(stopped["status"], json!("cancelled"));
    assert_eq!(stopped["runs"], json!([active_run]));
    fixture
        .running()
        .test_fields()
        .state
        .write()
        .unwrap()
        .runs
        .remove(&active_run);
    let repeated = fixture
        .command_ok(&base.owner, CommandCall::SubagentStop { subagent: active })
        .await;
    assert_eq!(repeated["status"], json!("cancelled"));
    assert!(repeated.get("runs").is_none());
    let (
        history_plan,
        subagent_plan,
        thread_plan,
        approvals_run_plan,
        chat_thread_plan,
        subagent_parent_plan,
        file_sha256_plan,
    ) = fixture.run_query_plans().await;
    assert!(history_plan.contains("runs_history"), "{history_plan}");
    assert!(
        subagent_plan.contains("runs_subagent_history"),
        "{subagent_plan}"
    );
    assert!(
        thread_plan.contains("runs_subagent_thread"),
        "{thread_plan}"
    );
    assert!(
        approvals_run_plan.contains("approvals_run"),
        "{approvals_run_plan}"
    );
    assert!(
        chat_thread_plan.contains("runs_chat_thread_seq"),
        "{chat_thread_plan}"
    );
    assert!(
        subagent_parent_plan.contains("runs_subagent_parent"),
        "{subagent_parent_plan}"
    );
    assert!(
        file_sha256_plan.contains("files_sha256"),
        "{file_sha256_plan}"
    );
    let group_message = Id::new();
    let removed_run = Id::new();
    fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::User(base.member.account.id),
                    json!({"message": group_message, "chat": base.group, "text": "member work"}),
                ),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({"run": removed_run, "chat": base.group, "bot": base.bot,
                           "command": Id::new(), "message": group_message,
                           "settles_command": false}),
                )
                .acting(base.member.account.id),
                draft(
                    EventKind::RunStarted,
                    Author::Bot(base.bot),
                    json!({"run": removed_run, "chat": base.group, "bot": base.bot,
                           "command": Id::new(), "message": group_message}),
                )
                .acting(base.member.account.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({"run": removed_run, "status": "succeeded", "reply": null,
                           "usage": null, "error": null}),
                )
                .acting(base.member.account.id),
            ],
            None,
        )
        .await;
    // Remove any Bots the Member owns (such as their initial Neha) before
    // recording UserRemoved, matching the departure cleanup's asset removal.
    let member_bots: Vec<Id> = fixture
        .command_ok(&base.member, CommandCall::BotList)
        .await
        .as_array()
        .unwrap()
        .iter()
        .filter(|owned| owned["owner"] == json!(base.member.account.id))
        .map(|owned| serde_json::from_value::<Id>(owned["id"].clone()).unwrap())
        .collect();
    for bot in member_bots {
        fixture
            .append(
                vec![draft(
                    EventKind::BotDeleted,
                    Author::User(base.member.account.id),
                    json!({"bot": bot, "deleted_by": base.member.account.id, "groups": []}),
                )],
                None,
            )
            .await;
    }
    fixture
        .append(
            vec![draft(
                EventKind::UserRemoved,
                Author::User(base.member.account.id),
                json!({"user": base.member.account.id, "owner": base.owner.account.id}),
            )],
            None,
        )
        .await;
    assert!(
        fixture
            .command(&base.member, CommandCall::RunShow { run: removed_run },)
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(&base.member, CommandCall::RunList(RunList::default()))
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(
                &base.member,
                CommandCall::SubagentList {
                    chat: base.group,
                    limit: None,
                },
            )
            .await
            .is_err()
    );
    fixture
        .append(
            vec![draft(
                EventKind::BotDeleted,
                Author::User(base.owner.account.id),
                json!({"bot": base.bot, "deleted_by": base.owner.account.id,
                       "groups": [base.group]}),
            )],
            None,
        )
        .await;
    assert!(
        fixture
            .command(&base.owner, CommandCall::RunShow { run: parent })
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::RunList(RunList {
                    chat: Some(base.chat),
                    ..RunList::default()
                }),
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::SubagentList {
                    chat: base.chat,
                    limit: None,
                },
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .command(
                &base.owner,
                CommandCall::SubagentShow { subagent: answered },
            )
            .await
            .is_err()
    );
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

        web_search_requests: 0,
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
    assert!(
        !fixture
            .running()
            .test_fields()
            .state
            .read()
            .unwrap()
            .runs
            .contains_key(&terminal),
        "terminal Runs are evicted from Hot; RunShow reads SQL"
    );
    let projected = fixture.reader().run_by_id(terminal).await.unwrap().unwrap();
    serde_json::to_value(&projected).unwrap();
    fixture.reader().run_snapshot(terminal).await.unwrap();
    let shown = fixture
        .command_ok(&base.owner, CommandCall::RunShow { run: terminal })
        .await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["usage"], json!(usage));
    assert_eq!(shown["actions"].as_array().unwrap().len(), 1);
    assert_eq!(shown["steps"].as_array().unwrap().len(), 1);
    assert!(shown["error"].is_null());
    assert!(shown.get("position").is_none());
    fixture
        .running()
        .test_fields()
        .state
        .write()
        .unwrap()
        .runs
        .remove(&terminal);
    let listed = fixture
        .command_ok(
            &base.owner,
            CommandCall::RunList(RunList {
                chat: Some(base.chat),
                ..RunList::default()
            }),
        )
        .await;
    let header = listed["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["run"] == json!(terminal))
        .unwrap();
    assert_eq!(header["action_count"], json!(1));
    assert_eq!(header["finished_at"], json!("2025-11-25T23:18:24.123456Z"));
    let trace = fixture
        .command_ok(
            &base.owner,
            CommandCall::RunTrace(RunTrace {
                run: terminal,
                step_cursor: None,
                action_cursor: None,
                direction: None,
                limit: None,
                include_internal: false,
            }),
        )
        .await;
    assert_eq!(
        trace["steps"][0]["actions"][0]["output"]["text"],
        json!("ok")
    );
    let detail = fixture
        .command_ok(
            &base.owner,
            CommandCall::RunItemDetail(RunItemDetail {
                run: terminal,
                target: RunItemTarget::Action {
                    action: serde_json::from_value(
                        trace["steps"][0]["actions"][0]["action"].clone(),
                    )
                    .unwrap(),
                },
            }),
        )
        .await;
    assert_eq!(detail["action"]["output"], json!("ok"));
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
    assert_eq!(
        fixture
            .command_ok(&base.owner, CommandCall::RunShow { run: cancelled })
            .await["status"],
        json!("cancelled"),
        "terminal history survives removal from Hot memory"
    );
    let mut page_runs = Vec::new();
    for _ in 0..3 {
        page_runs.push(
            terminal_run(
                fixture,
                &base,
                RunStatus::Succeeded,
                neha::usage::Usage::default(),
                now,
                None,
            )
            .await,
        );
    }
    let first_page = fixture
        .command_ok(
            &base.owner,
            CommandCall::RunList(RunList {
                chat: Some(base.chat),
                limit: Some(2),
                ..RunList::default()
            }),
        )
        .await;
    assert_eq!(
        first_page["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|run| run["run"].clone())
            .collect::<Vec<_>>(),
        vec![json!(page_runs[2]), json!(page_runs[1])]
    );
    let second_page = fixture
        .command_ok(
            &base.owner,
            CommandCall::RunList(RunList {
                chat: Some(base.chat),
                before_seq: serde_json::from_value(first_page["next_cursor"].clone()).unwrap(),
                limit: Some(2),
                ..RunList::default()
            }),
        )
        .await;
    assert_eq!(second_page["runs"][0]["run"], json!(page_runs[0]));

    let timed = Id::new();
    let timed_command = Id::new();
    let started_at = Timestamp::from_microseconds(1_000_000).unwrap();
    let finished_at = Timestamp::from_microseconds(3_500_000).unwrap();
    fixture
        .append(
            vec![
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({"run": timed, "chat": base.chat, "bot": base.bot,
                           "command": timed_command, "message": base.message,
                           "settles_command": false}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunStarted,
                    Author::Bot(base.bot),
                    json!({"run": timed, "chat": base.chat, "bot": base.bot,
                           "command": timed_command, "message": base.message}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunStep,
                    Author::Bot(base.bot),
                    json!({"run": timed, "step": 1, "tool_calls": 0}),
                )
                .acting(base.owner.account.id),
            ],
            Some(started_at),
        )
        .await;
    fixture
        .append(
            vec![
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({"run": timed, "status": "succeeded", "reply": null,
                       "usage": null, "error": null}),
                )
                .acting(base.owner.account.id),
            ],
            Some(finished_at),
        )
        .await;
    fixture
        .running()
        .test_fields()
        .state
        .write()
        .unwrap()
        .runs
        .remove(&timed);
    let timed_list = fixture
        .command_ok(
            &base.owner,
            CommandCall::RunList(RunList {
                chat: Some(base.chat),
                ..RunList::default()
            }),
        )
        .await;
    let timed_header = timed_list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["run"] == json!(timed))
        .unwrap();
    assert_eq!(timed_header["started_at"], json!("1970-01-01T00:00:01Z"));
    assert_eq!(timed_header["finished_at"], json!("1970-01-01T00:00:03.5Z"));
    assert_eq!(timed_header["duration_ms"], json!(2500));

    // The queued place comes from the projection, so both Runs are recorded
    // where a real queued Run lives; the Hot-only fields still prove that an
    // active Run's complete body wins over its projected header.
    let (first, second) = (Id::new(), Id::new());
    fixture
        .append(
            vec![
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({
                        "run": first,
                        "chat": base.chat,
                        "bot": base.bot,
                        "command": Id::new(),
                        "message": base.message,
                        "settles_command": false,
                    }),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({
                        "run": second,
                        "chat": base.chat,
                        "bot": base.bot,
                        "command": Id::new(),
                        "message": base.message,
                        "settles_command": false,
                    }),
                )
                .acting(base.owner.account.id),
            ],
            None,
        )
        .await;
    let active_image = blob(fixture, b"active image").await;
    let active_action = Id::new();
    {
        let mut state = fixture.running().test_fields().state.write().unwrap();
        let first = state.runs.get_mut(&first).unwrap();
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
            computer: None,
        });
    }
    assert!(
        fixture.reader().run_by_id(first).await.unwrap().is_none(),
        "a queued Run is not part of the terminal Run read"
    );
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
    fixture
        .append(
            vec![
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({
                        "run": first,
                        "status": "cancelled",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({
                        "run": second,
                        "status": "cancelled",
                        "reply": null,
                        "usage": null,
                        "error": null,
                    }),
                )
                .acting(base.owner.account.id),
            ],
            None,
        )
        .await;
    group_image_contract(fixture, &base).await;
    subagent_contract(fixture, &base).await;
    assert_eq!(
        http_get(
            fixture,
            &base.owner,
            &format!("/api/runs/{terminal}/actions/{terminal_action}/image"),
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "a deleted Bot removes the terminal picture read path"
    );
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
    // The contract asserts planner index selection, which reads table
    // statistics; accumulated rows in the shared schema can change the plan.
    let Some(fixture) = Fixture::postgres_isolated().await else {
        return;
    };
    run_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown_and_drop_schema().await;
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
    // The schema 69 fast path reads the maintained all-time totals beside the
    // bounded trailing-30-day Runs, so a direct `runs` edit is reflected after
    // the totals are rebuilt from the canonical rows.
    fixture.refresh_usage_totals().await;
    let aggregate = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(aggregate.total.uncached_input, 10);
    assert_eq!(aggregate.last_30_days.uncached_input, 9);
    assert_eq!(aggregate.last_7_days.uncached_input, 4);
    fixture.set_run_usage(old, i64::MAX).await;
    fixture.set_run_usage(twenty, i64::MAX).await;
    fixture.refresh_usage_totals().await;
    let aggregate = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(aggregate.total.uncached_input, u64::MAX);
    // Saturation is stored at `(SAT_HI, 0)` and decodes to `u64::MAX`.
    fixture
        .set_bot_usage_total_uncached(base.bot, 18_446_744_074, 0)
        .await;
    let aggregate = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(aggregate.total.uncached_input, u64::MAX);
    // A stored counter outside the radix invariant is corruption.
    fixture
        .set_bot_usage_total_uncached(base.bot, 0, 1_000_000_000)
        .await;
    assert!(
        matches!(
            fixture.reader().bot_usage(base.bot, now).await,
            Err(neha_record::store::StoreError::Corrupt(_))
        ),
        "a low word at or beyond the radix must surface as StoreError::Corrupt"
    );
    fixture.set_bot_usage_total_uncached(base.bot, -1, 0).await;
    assert!(
        matches!(
            fixture.reader().bot_usage(base.bot, now).await,
            Err(neha_record::store::StoreError::Corrupt(_))
        ),
        "a negative stored counter must surface as StoreError::Corrupt"
    );
    // A negative usage count inside the bounded window is corruption too.
    fixture.set_run_usage(twenty, -1).await;
    fixture.refresh_usage_totals().await;
    assert!(
        matches!(
            fixture.reader().bot_usage(base.bot, now).await,
            Err(neha_record::store::StoreError::Corrupt(_))
        ),
        "negative usage counts must surface as StoreError::Corrupt"
    );
    fixture.set_run_usage(twenty, 2).await;
    fixture.set_run_usage(old, 1).await;
    fixture.refresh_usage_totals().await;
    let aggregate = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(aggregate.total.uncached_input, 10);
    assert_eq!(aggregate.last_30_days.uncached_input, 9);
    assert_eq!(aggregate.last_7_days.uncached_input, 4);

    // Billing `bot_usage_costs` SQL aggregation: window cutoffs, acting-user
    // isolation, bot_filter, unpriced counts, and saturating `i64::MAX` sum.
    let store = fixture.running().test_fields().store.clone();
    let other_bot = Id::new();
    let make_usage_row = |id_key: &str,
                          acting_user: Id,
                          bot_id: Id,
                          created_at: i64,
                          cost: u64,
                          savings: u64,
                          status: neha::usage::PricingStatus| {
        neha_record::store::rows::UsageRecordRow {
            id: Id::new(),
            idempotency_key: id_key.to_owned(),
            created_at,
            month_key: "2026-04".to_owned(),
            day_key: "2026-04-01".to_owned(),
            acting_user_id: acting_user,
            bot_id: Some(bot_id),
            bot_name: Some("Bot".to_owned()),
            run_id: None,
            call_kind: neha::usage::UsageCallKind::Chat,
            provider_scope: neha::usage::ProviderScope::Space,
            provider_id: Id::new(),
            provider_name: "Test".to_owned(),
            model_name: "test-model".to_owned(),
            usage: neha::usage::Usage::default(),
            cost_micro_usd: cost,
            cache_savings_micro_usd: savings,
            pricing_status: status,
            deployment_synced: false,
        }
    };
    let now_us = now.as_microseconds();
    for row in [
        make_usage_row(
            "cost-old",
            base.owner.account.id,
            base.bot,
            now_us - 31 * DAY,
            100,
            10,
            neha::usage::PricingStatus::Priced,
        ),
        make_usage_row(
            "cost-20d",
            base.owner.account.id,
            base.bot,
            now_us - 20 * DAY,
            200,
            20,
            neha::usage::PricingStatus::Unpriced,
        ),
        make_usage_row(
            "cost-1d",
            base.owner.account.id,
            base.bot,
            now_us - DAY,
            400,
            40,
            neha::usage::PricingStatus::Priced,
        ),
        make_usage_row(
            "cost-future",
            base.owner.account.id,
            base.bot,
            now_us + DAY,
            800,
            80,
            neha::usage::PricingStatus::Priced,
        ),
        make_usage_row(
            "cost-other-user",
            base.member.account.id,
            base.bot,
            now_us - DAY,
            9_000,
            900,
            neha::usage::PricingStatus::Priced,
        ),
        make_usage_row(
            "cost-other-bot",
            base.owner.account.id,
            other_bot,
            now_us - DAY,
            555,
            55,
            neha::usage::PricingStatus::Priced,
        ),
    ] {
        store.record_usage(&row).await.unwrap();
    }
    // The same idempotency key is the same ledger row: the summary cost totals
    // must not count it a second time.
    store
        .record_usage(&make_usage_row(
            "cost-1d",
            base.owner.account.id,
            base.bot,
            now_us - DAY,
            400,
            40,
            neha::usage::PricingStatus::Priced,
        ))
        .await
        .unwrap();
    let all_costs = store
        .bot_usage_costs(base.owner.account.id, None, now_us)
        .await
        .unwrap();
    assert_eq!(all_costs.len(), 2);
    let primary = all_costs[&base.bot];
    assert_eq!(primary.total_cost_micro_usd, 1_500);
    assert_eq!(primary.last_30_days_cost_micro_usd, 600);
    assert_eq!(primary.last_7_days_cost_micro_usd, 400);
    assert_eq!(primary.cache_savings_micro_usd, 150);
    let filtered_costs = store
        .bot_usage_costs(base.owner.account.id, Some(base.bot), now_us)
        .await
        .unwrap();
    assert_eq!(filtered_costs.len(), 1);
    assert_eq!(filtered_costs[&base.bot], primary);
    // Overflow saturation: two `i64::MAX` rows saturate cleanly to `u64::MAX`.
    for key in ["cost-sat-1", "cost-sat-2"] {
        store
            .record_usage(&make_usage_row(
                key,
                base.owner.account.id,
                other_bot,
                now_us - DAY,
                i64::MAX as u64,
                i64::MAX as u64,
                neha::usage::PricingStatus::Priced,
            ))
            .await
            .unwrap();
    }
    let saturated = store
        .bot_usage_costs(base.owner.account.id, Some(other_bot), now_us)
        .await
        .unwrap();
    assert_eq!(saturated[&other_bot].total_cost_micro_usd, u64::MAX);
    assert_eq!(saturated[&other_bot].last_7_days_cost_micro_usd, u64::MAX);
    assert_eq!(saturated[&other_bot].cache_savings_micro_usd, u64::MAX);

    // Indexed `file_by_sha256` lookup returns the earliest matching File in the
    // target Chat and ignores other Chats, names, or media types.
    let (file_first, file_second, file_other_chat) = (Id::new(), Id::new(), Id::new());
    let digest = "f".repeat(64);
    fixture
        .append(
            vec![
                draft(
                    EventKind::FileAdded,
                    Author::User(base.owner.account.id),
                    json!({
                        "file": file_first,
                        "chat": base.chat,
                        "name": "spec.txt",
                        "media_type": "text/plain",
                        "size": 12,
                        "sha256": digest,
                    }),
                ),
                draft(
                    EventKind::FileAdded,
                    Author::User(base.owner.account.id),
                    json!({
                        "file": file_second,
                        "chat": base.chat,
                        "name": "spec.txt",
                        "media_type": "text/plain",
                        "size": 12,
                        "sha256": digest,
                    }),
                ),
                draft(
                    EventKind::FileAdded,
                    Author::User(base.owner.account.id),
                    json!({
                        "file": file_other_chat,
                        "chat": base.group,
                        "name": "spec.txt",
                        "media_type": "text/plain",
                        "size": 12,
                        "sha256": digest,
                    }),
                ),
            ],
            None,
        )
        .await;
    let found = fixture
        .reader()
        .file_by_sha256(
            base.chat,
            digest.clone(),
            "spec.txt".to_owned(),
            "text/plain".to_owned(),
        )
        .await
        .unwrap()
        .expect("matching File row");
    assert_eq!(found.id, file_first);
    assert!(
        fixture
            .reader()
            .file_by_sha256(
                base.chat,
                digest.clone(),
                "other.txt".to_owned(),
                "text/plain".to_owned(),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .reader()
            .file_by_sha256(
                base.chat,
                digest,
                "spec.txt".to_owned(),
                "application/octet-stream".to_owned(),
            )
            .await
            .unwrap()
            .is_none()
    );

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

/// Schema 69 usage summaries maintained by the projection write path.
///
/// A zero-token started Run establishes the totals row and `since`; a Run
/// started earlier moves `since` back; `UserRemoved` deletes the member's
/// private-chat Run and recomputes the affected Bot (advancing `since`); and
/// `BotDeleted` removes the Bot's totals row with its Runs.
async fn usage_summary_contract(fixture: &Fixture) {
    let base = base(fixture).await;
    let now = Timestamp::from_microseconds(NOW_MICROS).unwrap();
    let at = |days: i64| {
        Timestamp::from_microseconds(NOW_MICROS + days * 24 * 60 * 60 * 1_000_000).unwrap()
    };

    // Let the member own a private chat with this Bot.
    fixture
        .append(
            vec![draft(
                EventKind::BotAccessChanged,
                Author::User(base.owner.account.id),
                json!({"bot": base.bot, "access": {"kind": "everyone"}}),
            )],
            None,
        )
        .await;

    let _zero = terminal_run(fixture, &base, RunStatus::Succeeded, usage(0), at(-2), None).await;
    let summary = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(summary.total.uncached_input, 0);
    assert_eq!(summary.last_30_days.uncached_input, 0);
    assert_eq!(summary.since, Some(at(-2)));

    let _seven = terminal_run(fixture, &base, RunStatus::Succeeded, usage(7), at(-1), None).await;
    let _ten = terminal_run(
        fixture,
        &base,
        RunStatus::Succeeded,
        usage(3),
        at(-10),
        None,
    )
    .await;
    let summary = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(summary.total.uncached_input, 10);
    assert_eq!(summary.last_30_days.uncached_input, 10);
    assert_eq!(summary.last_7_days.uncached_input, 7);
    assert_eq!(
        summary.since,
        Some(at(-10)),
        "an earlier start moves since back"
    );

    // A member-owned private chat Run started before every surviving Run.
    let member_chat = Id::new();
    fixture
        .append(
            vec![draft(
                EventKind::ChatCreated,
                Author::User(base.member.account.id),
                json!({
                    "chat": member_chat,
                    "owner": base.member.account.id,
                    "bot": base.bot,
                }),
            )],
            None,
        )
        .await;
    let member_run = Id::new();
    let member_command = Id::new();
    let member_usage = usage(100);
    fixture
        .append(
            vec![
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({"run": member_run, "chat": member_chat, "bot": base.bot,
                           "command": member_command, "message": Id::new(),
                           "settles_command": false}),
                )
                .acting(base.member.account.id),
                draft(
                    EventKind::RunStarted,
                    Author::Bot(base.bot),
                    json!({"run": member_run, "chat": member_chat, "bot": base.bot,
                           "command": member_command, "message": Id::new()}),
                )
                .acting(base.member.account.id),
                draft(
                    EventKind::RunStep,
                    Author::Bot(base.bot),
                    json!({"run": member_run, "step": 1, "usage": member_usage,
                           "tool_calls": 0}),
                )
                .acting(base.member.account.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({"run": member_run, "status": "succeeded", "reply": null,
                           "usage": member_usage, "error": null}),
                )
                .acting(base.member.account.id),
            ],
            Some(at(-40)),
        )
        .await;
    let summary = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(summary.total.uncached_input, 110);
    assert_eq!(summary.since, Some(at(-40)));

    // Remove any Bots the Member owns before recording UserRemoved.
    let member_bots: Vec<Id> = fixture
        .command_ok(&base.member, CommandCall::BotList)
        .await
        .as_array()
        .unwrap()
        .iter()
        .filter(|owned| owned["owner"] == json!(base.member.account.id))
        .map(|owned| serde_json::from_value::<Id>(owned["id"].clone()).unwrap())
        .collect();
    for bot in member_bots {
        fixture
            .append(
                vec![draft(
                    EventKind::BotDeleted,
                    Author::User(base.member.account.id),
                    json!({"bot": bot, "deleted_by": base.member.account.id, "groups": []}),
                )],
                None,
            )
            .await;
    }
    fixture
        .append(
            vec![draft(
                EventKind::UserRemoved,
                Author::User(base.member.account.id),
                json!({"user": base.member.account.id, "owner": base.owner.account.id}),
            )],
            None,
        )
        .await;
    let summary = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(summary.total.uncached_input, 10);
    assert_eq!(summary.last_30_days.uncached_input, 10);
    assert_eq!(summary.last_7_days.uncached_input, 7);
    assert_eq!(summary.since, Some(at(-10)), "UserRemoved advances since");

    // Deleting the Bot removes its totals row with its Runs.
    fixture
        .append(
            vec![draft(
                EventKind::BotDeleted,
                Author::User(base.owner.account.id),
                json!({"bot": base.bot, "deleted_by": base.owner.account.id, "groups": []}),
            )],
            None,
        )
        .await;
    let gone = fixture.reader().bot_usage(base.bot, now).await.unwrap();
    assert_eq!(gone.total.uncached_input, 0);
    assert_eq!(gone.last_30_days.uncached_input, 0);
    assert_eq!(gone.since, None, "BotDeleted removes the totals row");
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_usage_summary_contract() {
    let fixture = Fixture::sqlite().await;
    usage_summary_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_usage_summary_contract() {
    let Some(fixture) = Fixture::postgres_isolated().await else {
        return;
    };
    usage_summary_contract(&fixture).await;
    fixture.shutdown_and_drop_schema().await;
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
    let Some(fixture) = Fixture::postgres_isolated().await else {
        return;
    };
    usage_and_plugin_contract(&fixture).await;
    fixture.shutdown_and_drop_schema().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_projection_standing_history_contract() {
    let fixture = ProjectionFixture::sqlite().await;
    automation_history_projection_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_standing_history_contract() {
    let Some(fixture) = ProjectionFixture::postgres().await else {
        return;
    };
    automation_history_projection_contract(&fixture).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sqlite_standing_history_command_contract() {
    let fixture = Fixture::sqlite().await;
    automation_history_command_contract(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_standing_history_command_contract() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    automation_history_command_contract(&fixture).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_canvas_saves_under_its_revision_and_reads_through_group_show() {
    let fixture = Fixture::sqlite().await;
    let base = base(&fixture).await;

    // A Post member writes the first Canvas without being the owner.
    let saved = fixture
        .command_ok(
            &base.member,
            CommandCall::GroupCanvasSave {
                group: base.group,
                expected_revision: 0,
                content: "# Plan\n\n- ship".to_owned(),
            },
        )
        .await;
    assert_eq!(saved["revision"], 1);
    assert_eq!(saved["content"], "# Plan\n\n- ship");
    assert_eq!(saved["updated_by"]["kind"], "user");
    assert_eq!(saved["updated_by"]["id"], json!(base.member.account.id));
    assert!(saved["updated_at"].is_string(), "the save states its time");

    let shown = fixture
        .command_ok(&base.owner, CommandCall::GroupShow { group: base.group })
        .await;
    assert_eq!(shown["canvas"]["revision"], 1);
    assert_eq!(shown["canvas"]["content"], "# Plan\n\n- ship");

    let next = fixture
        .command_ok(
            &base.member,
            CommandCall::GroupCanvasSave {
                group: base.group,
                expected_revision: 1,
                content: "# Plan\n\n- ship it".to_owned(),
            },
        )
        .await;
    assert_eq!(next["revision"], 2);

    // Clearing is a save like any other: the empty Canvas keeps a revision.
    let cleared = fixture
        .command_ok(
            &base.member,
            CommandCall::GroupCanvasSave {
                group: base.group,
                expected_revision: 2,
                content: String::new(),
            },
        )
        .await;
    assert_eq!(cleared["revision"], 3);
    assert_eq!(cleared["content"], "");
    let shown = fixture
        .command_ok(&base.owner, CommandCall::GroupShow { group: base.group })
        .await;
    assert_eq!(shown["canvas"]["revision"], 3);
    assert_eq!(shown["canvas"]["content"], "");

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_canvas_write_requires_post_and_a_current_revision() {
    let fixture = Fixture::sqlite().await;
    let base = base(&fixture).await;
    fixture
        .command_ok(
            &base.owner,
            CommandCall::GroupGrantSet {
                group: base.group,
                principal: GroupPrincipal::User {
                    id: base.member.account.id,
                },
                role: GroupRole::Read,
            },
        )
        .await;

    // Read is not Post: a read-only member cannot save.
    let refused = fixture
        .command(
            &base.member,
            CommandCall::GroupCanvasSave {
                group: base.group,
                expected_revision: 0,
                content: "read-only".to_owned(),
            },
        )
        .await
        .err()
        .expect("a read-only member cannot save the Canvas");
    assert_eq!(refused.code(), ErrorCode::Forbidden, "{refused:?}");

    // An outsider learns nothing about a private Group: both the existing
    // Group and an unknown one answer NotFound.
    let outsider = join(&fixture, "Eve").await;
    for group in [base.group, Id::new()] {
        let refused = fixture
            .command(
                &outsider,
                CommandCall::GroupCanvasSave {
                    group,
                    expected_revision: 0,
                    content: "outside".to_owned(),
                },
            )
            .await
            .err()
            .expect("an outsider cannot save the Canvas");
        assert_eq!(refused.code(), ErrorCode::NotFound, "{refused:?}");
    }

    fixture
        .command_ok(
            &base.owner,
            CommandCall::GroupCanvasSave {
                group: base.group,
                expected_revision: 0,
                content: "one".to_owned(),
            },
        )
        .await;
    let before_conflict = fixture
        .running()
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    let conflict = fixture
        .command(
            &base.owner,
            CommandCall::GroupCanvasSave {
                group: base.group,
                expected_revision: 0,
                content: "two".to_owned(),
            },
        )
        .await
        .err()
        .expect("a stale revision is refused");
    assert_eq!(conflict.code(), ErrorCode::Conflict, "{conflict:?}");
    let message = conflict.to_string();
    assert!(message.contains("revision 1"), "{message}");
    assert!(message.contains("updated_by user"), "{message}");
    assert_eq!(
        fixture
            .running()
            .test_fields()
            .store
            .last_seq()
            .await
            .unwrap(),
        before_conflict,
        "a refused save records no event"
    );

    let large = "x".repeat(MAX_GROUP_CANVAS_BYTES + 1);
    for content in [large, "a\0b".to_owned()] {
        let refused = fixture
            .command(
                &base.owner,
                CommandCall::GroupCanvasSave {
                    group: base.group,
                    expected_revision: 1,
                    content,
                },
            )
            .await
            .err()
            .expect("an invalid Canvas is refused");
        assert_eq!(refused.code(), ErrorCode::InvalidArgument, "{refused:?}");
    }

    // Everything refused above changed nothing.
    let shown = fixture
        .command_ok(&base.owner, CommandCall::GroupShow { group: base.group })
        .await;
    assert_eq!(shown["canvas"]["revision"], 1);
    assert_eq!(shown["canvas"]["content"], "one");

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_canvas_save_replays_without_a_second_event() {
    let fixture = Fixture::sqlite().await;
    let base = base(&fixture).await;
    let command_id = Id::new();
    let call = || CommandCall::GroupCanvasSave {
        group: base.group,
        expected_revision: 0,
        content: "once".to_owned(),
    };

    let first = fixture
        .command_with_id(&base.member, command_id, call())
        .await
        .expect("the first save commits");
    assert_eq!(first.result["revision"], 1);
    let replayed = fixture
        .command_with_id(&base.member, command_id, call())
        .await
        .expect("the same command id replays");
    assert_eq!(replayed.result, first.result);
    assert!(
        replayed.events.is_empty(),
        "a replay writes no event of its own"
    );
    let shown = fixture
        .command_ok(&base.owner, CommandCall::GroupShow { group: base.group })
        .await;
    assert_eq!(
        shown["canvas"]["revision"], 1,
        "the replay did not save a second revision"
    );

    // The same command id with another payload is not a replay.
    let reused = fixture
        .command_with_id(
            &base.member,
            command_id,
            CommandCall::GroupCanvasSave {
                group: base.group,
                expected_revision: 1,
                content: "other".to_owned(),
            },
        )
        .await
        .err()
        .expect("a reused command id is refused");
    assert_eq!(reused.code(), ErrorCode::IdempotencyConflict, "{reused:?}");

    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn postgres_ssh_computer_keeps_its_sealed_credential_across_a_restart() {
    use neha::record::ComputerSharing;
    use neha::surface::{ComputerSshCreate, ComputerSshProbe, SshAuthInput};

    use crate::test_support::ssh::MockSshServer;

    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    let owner = owner(&fixture).await;
    let server = MockSshServer::start().await;
    let created = fixture
        .command_ok(
            &owner,
            CommandCall::ComputerSshCreate(ComputerSshCreate {
                name: "Build Box".to_owned(),
                host: "127.0.0.1".to_owned(),
                port: server.port(),
                username: "tester".to_owned(),
                auth: SshAuthInput::Password {
                    password: server.password().to_owned(),
                },
                host_key_fingerprint: server.fingerprint().to_owned(),
                working_dir: Some("/srv".to_owned()),
                sharing: ComputerSharing::Exclusive,
                read_only: false,
            }),
        )
        .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let probe = |computer: Id| {
        CommandCall::ComputerSshProbe(ComputerSshProbe {
            computer: Some(computer),
            host: "127.0.0.1".to_owned(),
            port: server.port(),
            username: "tester".to_owned(),
            auth: None,
            host_key_fingerprint: None,
        })
    };
    let before = fixture.command_ok(&owner, probe(computer)).await;
    assert_eq!(before["auth_ok"], true, "{before}");
    assert_eq!(before["sftp_ok"], true, "{before}");

    let fixture = fixture.restart_postgres().await;
    let after = fixture.command_ok(&owner, probe(computer)).await;
    assert_eq!(after["auth_ok"], true, "{after}");
    assert_eq!(after["sftp_ok"], true, "{after}");
    fixture.shutdown().await;
}

async fn assert_message_pagination_previews_and_bounded_reads(fixture: &Fixture) {
    let base = base(fixture).await;
    let owner_author = Author::User(base.owner.account.id);

    // Empty group omits `last_message_preview`; seeded `base.chat` reflects its anchor message.
    let initial_groups = fixture
        .command_ok(&base.owner, CommandCall::GroupList)
        .await;
    let initial_group = initial_groups
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(base.group))
        .unwrap();
    assert!(initial_group.get("last_message_preview").is_none());

    let initial_chats = fixture.command_ok(&base.owner, CommandCall::ChatList).await;
    let initial_chat = initial_chats
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(base.chat))
        .unwrap();
    assert_eq!(
        initial_chat["last_message_preview"]["text"],
        json!("anchor")
    );

    // Seed 7 more Chat messages (8 total including `base.message`), ending with a >512-byte
    // multi-byte UTF-8 message carrying a File and Card.
    let file_id = add_file(
        fixture,
        &base,
        base.chat,
        owner_author,
        "brief.txt",
        b"hello",
    )
    .await;
    let mut chat_messages = vec![base.message];
    let long_utf8 = format!("{}{}", "界".repeat(200), "tail");
    for idx in 1..8usize {
        let message_id = Id::new();
        chat_messages.push(message_id);
        let mut payload = json!({
            "message": message_id,
            "chat": base.chat,
            "text": if idx == 7 { long_utf8.clone() } else { format!("msg-{idx}") },
        });
        if idx == 7 {
            payload["file"] = json!(file_id);
            payload["card"] = json!({"kind": "app", "file": file_id});
        }
        fixture
            .append(
                vec![draft(EventKind::MessageAdded, owner_author, payload)],
                Some(Timestamp::from_microseconds(NOW_MICROS + (idx as i64) * 1_000).unwrap()),
            )
            .await;
    }

    // 1) Chat tail pagination, backward cursor walk, forward catch-up, and O(1) single-message lookup.
    let page1 = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: None,
                before_seq: None,
                limit: Some(3),
                message: None,
            },
        )
        .await;
    let p1_msgs = page1["messages"].as_array().unwrap();
    assert_eq!(p1_msgs.len(), 3);
    assert_eq!(p1_msgs[0]["id"], json!(chat_messages[5]));
    assert_eq!(p1_msgs[2]["id"], json!(chat_messages[7]));
    assert_eq!(page1["has_more"], json!(true));
    let cursor1: Seq = serde_json::from_value(page1["older_cursor"].clone()).unwrap();
    assert_eq!(
        cursor1,
        serde_json::from_value::<Seq>(p1_msgs[0]["seq"].clone()).unwrap()
    );

    let page2 = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: None,
                before_seq: Some(cursor1),
                limit: Some(3),
                message: None,
            },
        )
        .await;
    let p2_msgs = page2["messages"].as_array().unwrap();
    assert_eq!(p2_msgs.len(), 3);
    assert_eq!(p2_msgs[0]["id"], json!(chat_messages[2]));
    assert_eq!(p2_msgs[2]["id"], json!(chat_messages[4]));
    assert_eq!(page2["has_more"], json!(true));
    let cursor2: Seq = serde_json::from_value(page2["older_cursor"].clone()).unwrap();

    let page3 = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: None,
                before_seq: Some(cursor2),
                limit: Some(3),
                message: None,
            },
        )
        .await;
    let p3_msgs = page3["messages"].as_array().unwrap();
    assert_eq!(p3_msgs.len(), 2);
    assert_eq!(p3_msgs[0]["id"], json!(chat_messages[0]));
    assert_eq!(p3_msgs[1]["id"], json!(chat_messages[1]));
    assert_eq!(page3["has_more"], json!(false));
    assert!(page3.get("older_cursor").is_none());

    // Forward catch-up using `from`.
    let forward = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: Some(cursor2),
                before_seq: None,
                limit: Some(2),
                message: None,
            },
        )
        .await;
    let fwd_msgs = forward["messages"].as_array().unwrap();
    assert_eq!(fwd_msgs.len(), 2);
    assert_eq!(fwd_msgs[0]["id"], json!(chat_messages[3]));
    assert_eq!(fwd_msgs[1]["id"], json!(chat_messages[4]));
    assert_eq!(forward["has_more"], json!(true));
    assert!(forward.get("older_cursor").is_none());

    // Single-message O(1) lookup by ID.
    let single = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: None,
                before_seq: None,
                limit: None,
                message: Some(chat_messages[1]),
            },
        )
        .await;
    let single_msgs = single["messages"].as_array().unwrap();
    assert_eq!(single_msgs.len(), 1);
    assert_eq!(single_msgs[0]["id"], json!(chat_messages[1]));
    assert_eq!(single["has_more"], json!(false));

    // Parameter validation rejects invalid/mutually-exclusive combinations.
    for invalid in [
        CommandCall::ChatRead {
            chat: base.chat,
            from: None,
            before_seq: None,
            limit: Some(0),
            message: None,
        },
        CommandCall::ChatRead {
            chat: base.chat,
            from: Some(cursor2),
            before_seq: Some(cursor1),
            limit: Some(5),
            message: None,
        },
        CommandCall::ChatRead {
            chat: base.chat,
            from: None,
            before_seq: None,
            limit: Some(5),
            message: Some(chat_messages[0]),
        },
        CommandCall::ConversationRead {
            conversation: base.group,
            from: None,
            thread: Some(base.message),
            before_seq: None,
            limit: Some(5),
            roots_only: true,
            message: None,
        },
    ] {
        let err = fixture
            .command(&base.owner, invalid)
            .await
            .err()
            .expect("invalid message pagination params must be rejected");
        assert_eq!(err.code(), ErrorCode::InvalidArgument, "{err:?}");
    }

    // 2) Group `roots_only: true` stays immune to a busy Thread with 60 replies.
    let first_root = Id::new();
    let second_root = Id::new();
    let mut group_drafts = vec![
        draft(
            EventKind::MessageAdded,
            owner_author,
            json!({"message": first_root, "chat": base.group, "text": "First root"}),
        ),
        draft(
            EventKind::MessageAdded,
            owner_author,
            json!({"message": second_root, "chat": base.group, "text": "Second root"}),
        ),
    ];
    for reply_idx in 0..60usize {
        group_drafts.push(draft(
            EventKind::MessageAdded,
            owner_author,
            json!({
                "message": Id::new(),
                "chat": base.group,
                "reply_to": first_root,
                "text": format!("reply-{reply_idx}"),
            }),
        ));
    }
    fixture.append(group_drafts, None).await;

    let group_roots = fixture
        .command_ok(
            &base.owner,
            CommandCall::ConversationRead {
                conversation: base.group,
                from: None,
                thread: None,
                before_seq: None,
                limit: Some(50),
                roots_only: true,
                message: None,
            },
        )
        .await;
    let root_ids: Vec<Id> = group_roots["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| serde_json::from_value(m["id"].clone()).unwrap())
        .collect();
    assert_eq!(root_ids, vec![first_root, second_root]);
    assert_eq!(group_roots["has_more"], json!(false));

    let thread_page = fixture
        .command_ok(
            &base.owner,
            CommandCall::ConversationRead {
                conversation: base.group,
                from: None,
                thread: Some(first_root),
                before_seq: None,
                limit: Some(20),
                roots_only: false,
                message: None,
            },
        )
        .await;
    assert_eq!(thread_page["messages"].as_array().unwrap().len(), 20);
    assert_eq!(thread_page["has_more"], json!(true));
    assert!(thread_page.get("older_cursor").is_some());

    // 3) Batched `last_message_preview` across `chat_list`, `conversation_list`, and `group_list`.
    let chats = fixture.command_ok(&base.owner, CommandCall::ChatList).await;
    let chat_preview = &chats
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(base.chat))
        .unwrap()["last_message_preview"];
    let preview_text = chat_preview["text"].as_str().unwrap();
    assert!(
        preview_text.len() <= neha_record::store::read::MAX_PREVIEW_TEXT_BYTES,
        "preview bytes {} exceeded 512",
        preview_text.len()
    );
    assert!(preview_text.starts_with("界界界"));
    assert_eq!(chat_preview["file"], json!(true));
    assert_eq!(chat_preview["card"], json!(true));
    assert!(chat_preview["at"].as_str().is_some());

    let groups = fixture
        .command_ok(&base.owner, CommandCall::GroupList)
        .await;
    let group_preview = &groups
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(base.group))
        .unwrap()["last_message_preview"];
    assert_eq!(group_preview["text"], json!("reply-59"));
    assert_eq!(group_preview["file"], json!(false));
    assert_eq!(group_preview["card"], json!(false));

    let conversations = fixture
        .command_ok(&base.owner, CommandCall::ConversationList)
        .await;
    let conv_chat = conversations
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(base.chat))
        .unwrap();
    assert_eq!(conv_chat["last_message_preview"]["file"], json!(true));
    let conv_group = conversations
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(base.group))
        .unwrap();
    assert_eq!(
        conv_group["last_message_preview"]["text"],
        json!("reply-59")
    );

    // 4) Bounded `file_list`, `task_list`, `subagent_list`, and batched `board_library`.
    let _f2 = add_file(fixture, &base, base.chat, owner_author, "two.txt", b"2").await;
    let _f3 = add_file(fixture, &base, base.chat, owner_author, "three.txt", b"3").await;
    let files_page = fixture
        .command_ok(
            &base.owner,
            CommandCall::FileList {
                chat: base.chat,
                before_seq: None,
                limit: Some(2),
            },
        )
        .await;
    let files_arr = files_page.as_array().unwrap();
    assert_eq!(files_arr.len(), 2);
    assert_eq!(files_arr[0]["name"], json!("two.txt"));
    assert_eq!(files_arr[1]["name"], json!("three.txt"));
    let first_file_seq: Seq = serde_json::from_value(files_arr[0]["seq"].clone()).unwrap();
    let older_files = fixture
        .command_ok(
            &base.owner,
            CommandCall::FileList {
                chat: base.chat,
                before_seq: Some(first_file_seq),
                limit: Some(2),
            },
        )
        .await;
    assert_eq!(older_files.as_array().unwrap().len(), 1);
    assert_eq!(older_files[0]["name"], json!("brief.txt"));

    let board: Id = serde_json::from_value(
        fixture
            .command_ok(
                &base.owner,
                CommandCall::BoardCreate {
                    description: None,
                    name: "Paged Board".to_owned(),
                    users: vec![],
                    bots: vec![base.bot],
                    claimants: vec![base.bot],
                    tags: vec![],
                    public: false,
                },
            )
            .await["board"]
            .clone(),
    )
    .unwrap();
    // Append 5 tasks with `created` timestamps running in reverse of `task_id` order
    // so keyset pagination proves consistent `task_id ASC` ordering with zero duplicates/skips.
    let mut expected_task_ids = Vec::new();
    for idx in 0..5usize {
        let root = Id::new();
        let task = Id::new();
        expected_task_ids.push(task);
        let at = Timestamp::from_microseconds(NOW_MICROS + ((10 - idx) as i64) * 1_000).unwrap();
        fixture
            .append(
                vec![
                    draft(
                        EventKind::MessageAdded,
                        owner_author,
                        json!({"chat": board, "message": root, "text": format!("task-{idx}")}),
                    ),
                    draft(
                        EventKind::TaskCreated,
                        owner_author,
                        json!({"task": task, "group": board, "root_message": root, "owner": base.owner.account.id, "state": "ready"}),
                    ),
                ],
                Some(at),
            )
            .await;
    }
    expected_task_ids.sort_unstable();
    let mut collected_task_ids = Vec::new();
    let mut after_task = None;
    loop {
        let page = fixture
            .command_ok(
                &base.owner,
                CommandCall::TaskList {
                    group: Some(board),
                    board: None,
                    after_task,
                    limit: Some(2),
                },
            )
            .await;
        let rows = page.as_array().unwrap();
        if rows.is_empty() {
            break;
        }
        assert!(rows.len() <= 2);
        for row in rows {
            collected_task_ids.push(serde_json::from_value::<Id>(row["task"].clone()).unwrap());
        }
        after_task = collected_task_ids.last().copied();
    }
    assert_eq!(collected_task_ids, expected_task_ids);

    // Cross-page `fill_run_summaries`: an intermediate Bot File message on an older page
    // must NOT receive `run_summary` when the Run's final `reply` sits on a newer page.
    let prompt_msg = Id::new();
    let intermediate_msg = Id::new();
    let final_reply_msg = Id::new();
    let run_id = Id::new();
    let cmd_id = Id::new();
    let run_file = add_file(
        fixture,
        &base,
        base.chat,
        Author::Bot(base.bot),
        "out.txt",
        b"ok",
    )
    .await;
    fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    owner_author,
                    json!({"message": prompt_msg, "chat": base.chat, "text": "run me"}),
                ),
                draft(
                    EventKind::RunQueued,
                    Author::Bot(base.bot),
                    json!({"run": run_id, "chat": base.chat, "bot": base.bot, "command": cmd_id, "message": prompt_msg}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunStarted,
                    Author::Bot(base.bot),
                    json!({"run": run_id, "chat": base.chat, "bot": base.bot, "command": cmd_id, "message": prompt_msg}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::MessageAdded,
                    Author::Bot(base.bot),
                    json!({"message": intermediate_msg, "chat": base.chat, "text": "here is a file", "file": run_file, "run": run_id}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::MessageAdded,
                    Author::Bot(base.bot),
                    json!({"message": final_reply_msg, "chat": base.chat, "text": "all done", "run": run_id}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::RunFinished,
                    Author::Bot(base.bot),
                    json!({"run": run_id, "status": "succeeded", "reply": final_reply_msg, "usage": null, "error": null}),
                )
                .acting(base.owner.account.id),
            ],
            Some(Timestamp::from_microseconds(NOW_MICROS + 20_000).unwrap()),
        )
        .await;
    let newest_one = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: None,
                before_seq: None,
                limit: Some(1),
                message: None,
            },
        )
        .await;
    assert_eq!(newest_one["messages"][0]["id"], json!(final_reply_msg));
    assert!(
        newest_one["messages"][0]["run_summary"].is_object(),
        "final reply must carry run_summary"
    );
    let reply_cursor: Seq = serde_json::from_value(newest_one["older_cursor"].clone()).unwrap();
    let older_one = fixture
        .command_ok(
            &base.owner,
            CommandCall::ChatRead {
                chat: base.chat,
                from: None,
                before_seq: Some(reply_cursor),
                limit: Some(1),
                message: None,
            },
        )
        .await;
    assert_eq!(older_one["messages"][0]["id"], json!(intermediate_msg));
    assert!(
        older_one["messages"][0].get("run_summary").is_none(),
        "intermediate message on older page must not repeat run_summary when reply exists on another page"
    );

    // `board_library` uses batched `pages_by_ids` + bounded `files_page`.
    let page_a = Id::new();
    let page_b = Id::new();
    let digest = "a".repeat(64);
    fixture
        .append(
            vec![
                draft(
                    EventKind::PageCreated,
                    Author::Bot(base.bot),
                    json!({"page": page_a, "source_chat": board, "owner": base.owner.account.id, "bot": base.bot, "title": "First"}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::PageSaved,
                    Author::Bot(base.bot),
                    json!({"page": page_a, "version": 1, "media_type": "text/html", "size": 10, "sha256": digest}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::PageCreated,
                    Author::Bot(base.bot),
                    json!({"page": page_b, "source_chat": board, "owner": base.owner.account.id, "bot": base.bot, "title": "Second"}),
                )
                .acting(base.owner.account.id),
                draft(
                    EventKind::PageSaved,
                    Author::Bot(base.bot),
                    json!({"page": page_b, "version": 1, "media_type": "text/html", "size": 10, "sha256": digest}),
                )
                .acting(base.owner.account.id),
            ],
            Some(Timestamp::from_microseconds(NOW_MICROS + 10_000).unwrap()),
        )
        .await;
    let _board_file = add_file(fixture, &base, board, owner_author, "spec.md", b"spec").await;
    let library = fixture
        .command_ok(
            &base.owner,
            CommandCall::BoardLibrary {
                board,
                pages_cursor: None,
                files_cursor: None,
                limit: None,
            },
        )
        .await;
    assert_eq!(library["pages"].as_array().unwrap().len(), 2);
    assert_eq!(library["files"].as_array().unwrap().len(), 1);

    let subagent_err = fixture
        .command(
            &base.owner,
            CommandCall::SubagentList {
                chat: base.chat,
                limit: Some(0),
            },
        )
        .await
        .err()
        .expect("subagent_list limit=0 must be rejected");
    assert_eq!(subagent_err.code(), ErrorCode::InvalidArgument);
}

#[tokio::test(flavor = "multi_thread")]
async fn message_pagination_previews_and_bounded_reads_sqlite() {
    let fixture = Fixture::sqlite().await;
    assert_message_pagination_previews_and_bounded_reads(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn message_pagination_previews_and_bounded_reads_postgres() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    assert_message_pagination_previews_and_bounded_reads(&fixture).await;
    fixture.shutdown().await;
}

/// One Bot-authored Message draft, optionally carrying a Card.
fn bot_message(base: &Base, bot: Id, chat: Id, text: &str, card: Option<Value>) -> EventDraft {
    let mut payload = json!({"message": Id::new(), "chat": chat, "text": text});
    if let Some(card) = card {
        payload["card"] = card;
    }
    draft(EventKind::MessageAdded, Author::Bot(bot), payload).acting(base.owner.account.id)
}

/// Creates one Bot and its Chat on a fresh Computer for `base.owner`.
async fn new_bot_chat(fixture: &Fixture, base: &Base) -> (Id, Id) {
    let owner = base.owner.account.id;
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    fixture
        .append(
            vec![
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
                        "chat": chat,
                    }),
                ),
                draft(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
            ],
            None,
        )
        .await;
    (bot, chat)
}

/// One valid `skill_save` Card in `state` for a stub draft.
fn skill_save_card(state: &str, title: &str) -> Value {
    let mut input = json!({
        "state": state,
        "draft": "a".repeat(64),
        "name": "sort-raw-photos",
        "title": title,
        "description": "Sort photos into dated folders.",
        "scope": "bot",
    });
    match state {
        "pending" => {
            input["reasons"] = json!(["scripts"]);
            input["script_names"] = json!(["sort.py"]);
        }
        "saved" => {
            input["skill"] = json!(Id::new());
            input["snapshot"] = json!("b".repeat(64));
        }
        "undone" => {
            input["skill"] = json!(Id::new());
        }
        _ => {}
    }
    json!({"kind": SKILL_SAVE_CARD_KIND, "input": input})
}

/// Returns one listed Conversation entry by id.
fn listed_entry(list: &Value, id: Id) -> &Value {
    list.as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(id))
        .unwrap_or_else(|| panic!("{id} is listed"))
}

async fn assert_skill_save_cards_skip_last_message_preview(fixture: &Fixture) {
    let base = base(fixture).await;
    let owner = base.owner.account.id;

    // 1) A text Message followed by `skill_save` Cards keeps the text preview,
    //    with the text Message's timestamp and no Card or File flags.
    let text_at = Timestamp::from_microseconds(NOW_MICROS + 1_000).unwrap();
    let saved_at = Timestamp::from_microseconds(NOW_MICROS + 2_000).unwrap();
    let undone_at = Timestamp::from_microseconds(NOW_MICROS + 3_000).unwrap();
    fixture
        .append(
            vec![bot_message(
                &base,
                base.bot,
                base.chat,
                "Sorted the photos",
                None,
            )],
            Some(text_at),
        )
        .await;
    fixture
        .append(
            vec![bot_message(
                &base,
                base.bot,
                base.chat,
                "",
                Some(skill_save_card("saved", "Sort photos")),
            )],
            Some(saved_at),
        )
        .await;
    let chats = fixture.command_ok(&base.owner, CommandCall::ChatList).await;
    let preview = &listed_entry(&chats, base.chat)["last_message_preview"];
    assert_eq!(preview["text"], json!("Sorted the photos"));
    assert_eq!(preview["file"], json!(false));
    assert_eq!(preview["card"], json!(false));
    assert_eq!(preview["at"], json!(text_at));

    // A run of `skill_save` Cards longer than one backward scan page keeps
    // scanning past every one of them.
    let cards: Vec<EventDraft> = (0..33)
        .map(|_| {
            bot_message(
                &base,
                base.bot,
                base.chat,
                "",
                Some(skill_save_card("undone", "Sort photos")),
            )
        })
        .collect();
    fixture.append(cards, Some(undone_at)).await;
    let chats = fixture.command_ok(&base.owner, CommandCall::ChatList).await;
    let preview = &listed_entry(&chats, base.chat)["last_message_preview"];
    assert_eq!(preview["text"], json!("Sorted the photos"));
    assert_eq!(preview["file"], json!(false));
    assert_eq!(preview["card"], json!(false));
    assert_eq!(preview["at"], json!(text_at));
    let conversations = fixture
        .command_ok(&base.owner, CommandCall::ConversationList)
        .await;
    assert_eq!(
        &listed_entry(&conversations, base.chat)["last_message_preview"],
        preview,
        "ConversationList reads the same preview as ChatList"
    );

    // 2) A Chat whose only Message is a `skill_save` Card has no preview.
    let (only_bot, only_card_chat) = new_bot_chat(fixture, &base).await;
    fixture
        .append(
            vec![bot_message(
                &base,
                only_bot,
                only_card_chat,
                "",
                Some(skill_save_card("pending", "Sort photos")),
            )],
            Some(saved_at),
        )
        .await;
    let chats = fixture.command_ok(&base.owner, CommandCall::ChatList).await;
    assert!(
        listed_entry(&chats, only_card_chat)
            .get("last_message_preview")
            .is_none(),
        "a Chat with only a `skill_save` Card must show no preview"
    );
    let conversations = fixture
        .command_ok(&base.owner, CommandCall::ConversationList)
        .await;
    assert!(
        listed_entry(&conversations, only_card_chat)
            .get("last_message_preview")
            .is_none()
    );

    // 3) A `view` Card is still a preview when a `skill_save` Card follows it:
    //    the view summary and Card flag survive the skip.
    let (view_bot, view_chat) = new_bot_chat(fixture, &base).await;
    let view_at = Timestamp::from_microseconds(NOW_MICROS + 4_000).unwrap();
    fixture
        .append(
            vec![bot_message(
                &base,
                view_bot,
                view_chat,
                "",
                Some(json!({
                    "kind": VIEW_CARD_KIND,
                    "input": {
                        "title": "Release Checklist",
                        "subtitle": "v2.4",
                        "body": [{"kind": "detail", "label": "Tests", "value": "Green"}],
                    }
                })),
            )],
            Some(view_at),
        )
        .await;
    fixture
        .append(
            vec![bot_message(
                &base,
                view_bot,
                view_chat,
                "",
                Some(skill_save_card("saved", "Sort photos")),
            )],
            Some(saved_at),
        )
        .await;
    let chats = fixture.command_ok(&base.owner, CommandCall::ChatList).await;
    let preview = &listed_entry(&chats, view_chat)["last_message_preview"];
    assert_eq!(preview["text"], json!("Release Checklist — v2.4"));
    assert_eq!(preview["file"], json!(false));
    assert_eq!(preview["card"], json!(true));
    assert_eq!(preview["at"], json!(view_at));

    // 4) A normal `app` Card is not skipped: its File and Card flags stay.
    let (app_bot, app_chat) = new_bot_chat(fixture, &base).await;
    let app_file = add_file(
        fixture,
        &base,
        app_chat,
        Author::Bot(app_bot),
        "app.html",
        b"<p>app</p>",
    )
    .await;
    let app_at = Timestamp::from_microseconds(NOW_MICROS + 5_000).unwrap();
    fixture
        .append(
            vec![
                draft(
                    EventKind::MessageAdded,
                    Author::Bot(app_bot),
                    json!({
                        "message": Id::new(),
                        "chat": app_chat,
                        "text": "",
                        "file": app_file,
                        "card": {"kind": APP_CARD_KIND, "file": app_file},
                    }),
                )
                .acting(owner),
            ],
            Some(app_at),
        )
        .await;
    fixture
        .append(
            vec![bot_message(
                &base,
                app_bot,
                app_chat,
                "",
                Some(skill_save_card("saved", "Sort photos")),
            )],
            Some(saved_at),
        )
        .await;
    let chats = fixture.command_ok(&base.owner, CommandCall::ChatList).await;
    let preview = &listed_entry(&chats, app_chat)["last_message_preview"];
    assert_eq!(preview["text"], json!(""));
    assert_eq!(preview["file"], json!(true));
    assert_eq!(preview["card"], json!(true));
    assert_eq!(preview["at"], json!(app_at));

    // 5) Groups share the batched read and skip `skill_save` Cards the same way.
    let group_at = Timestamp::from_microseconds(NOW_MICROS + 6_000).unwrap();
    fixture
        .append(
            vec![bot_message(
                &base,
                base.bot,
                base.group,
                "Group progress",
                None,
            )],
            Some(group_at),
        )
        .await;
    fixture
        .append(
            vec![bot_message(
                &base,
                base.bot,
                base.group,
                "",
                Some(skill_save_card("dismissed", "Sort photos")),
            )],
            Some(saved_at),
        )
        .await;
    let groups = fixture
        .command_ok(&base.owner, CommandCall::GroupList)
        .await;
    let preview = &listed_entry(&groups, base.group)["last_message_preview"];
    assert_eq!(preview["text"], json!("Group progress"));
    assert_eq!(preview["file"], json!(false));
    assert_eq!(preview["card"], json!(false));
    assert_eq!(preview["at"], json!(group_at));
}

#[tokio::test(flavor = "multi_thread")]
async fn skill_save_cards_skip_last_message_preview_sqlite() {
    let fixture = Fixture::sqlite().await;
    assert_skill_save_cards_skip_last_message_preview(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn skill_save_cards_skip_last_message_preview_postgres() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    assert_skill_save_cards_skip_last_message_preview(&fixture).await;
    fixture.shutdown().await;
}

async fn assert_bot_workspace_dir_reservations(fixture: &Fixture) {
    let base = base(fixture).await;
    let owner = base.owner.account.id;
    let laptop = Id::new();
    let desk = Id::new();
    let uber = Id::new();
    let legacy = Id::new();
    fixture
        .append(
            vec![
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": laptop,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/home/ada/laptop",
                        "name": "Laptop",
                        "sharing": "shared",
                    }),
                ),
                draft(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": desk,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/home/ada/desk",
                        "name": "Desk",
                        "sharing": "shared",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": uber,
                        "owner": owner,
                        "name": "Über",
                        "computer": laptop,
                        "chat": Id::new(),
                        "workspace_dir": "Über",
                    }),
                ),
                draft(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": legacy,
                        "owner": owner,
                        "name": "Legacy",
                        "computer": desk,
                        "chat": Id::new(),
                    }),
                ),
            ],
            None,
        )
        .await;
    let reader = fixture.reader();

    // A point lookup takes the lowercased folder names and returns only the
    // rows that exist among them.
    let point = reader
        .bot_workspace_dir_reservations(laptop, vec!["über".to_owned(), "free".to_owned()])
        .await
        .unwrap();
    assert_eq!(point.len(), 1);
    assert_eq!(point.get("über").copied(), Some(Some(uber)));

    // An empty list reads every reservation of that Computer, with a Bot
    // recorded without a workspace folder occupying its identifier.
    let all = reader
        .bot_workspace_dir_reservations(laptop, Vec::new())
        .await
        .unwrap();
    assert_eq!(
        all.get("über").copied(),
        Some(Some(uber)),
        "the stored key uses full Unicode lowercase"
    );
    assert_eq!(all.len(), 1);
    let desk_all = reader
        .bot_workspace_dir_reservations(desk, Vec::new())
        .await
        .unwrap();
    let legacy_folder = legacy.to_string().to_lowercase();
    assert_eq!(desk_all.get(&legacy_folder).copied(), Some(Some(legacy)));
    assert_eq!(desk_all.len(), 1);

    // A lookup larger than one statement chunk still returns its match.
    let mut many: Vec<String> = (0..600).map(|index| format!("missing-{index}")).collect();
    many.push("über".to_owned());
    let chunked = reader
        .bot_workspace_dir_reservations(laptop, many)
        .await
        .unwrap();
    assert_eq!(chunked.len(), 1);
    assert_eq!(chunked.get("über").copied(), Some(Some(uber)));

    // A deleted Bot keeps its tombstone on its Computer.
    fixture
        .append(
            vec![draft(
                EventKind::BotDeleted,
                Author::User(owner),
                json!({"bot": uber, "deleted_by": owner, "groups": []}),
            )],
            None,
        )
        .await;
    let tombstone = reader
        .bot_workspace_dir_reservations(laptop, vec!["über".to_owned()])
        .await
        .unwrap();
    assert_eq!(
        tombstone.get("über").copied(),
        Some(Some(uber)),
        "a deleted Bot's folder stays reserved"
    );

    // Deleting its Computer clears every row the Computer held.
    fixture
        .append(
            vec![draft(
                EventKind::ComputerDeleted,
                Author::User(owner),
                json!({"computer": laptop}),
            )],
            None,
        )
        .await;
    let cleared = reader
        .bot_workspace_dir_reservations(laptop, Vec::new())
        .await
        .unwrap();
    assert!(
        cleared.is_empty(),
        "deleting a Computer removes all of its folder reservations"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_workspace_dir_reservations_sqlite() {
    let fixture = Fixture::sqlite().await;
    assert_bot_workspace_dir_reservations(&fixture).await;
    fixture.shutdown().await;
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn bot_workspace_dir_reservations_postgres() {
    let Some(fixture) = Fixture::postgres().await else {
        return;
    };
    assert_bot_workspace_dir_reservations(&fixture).await;
    fixture.shutdown().await;
}
