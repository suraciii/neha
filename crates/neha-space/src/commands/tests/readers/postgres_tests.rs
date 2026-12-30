//! PostgreSQL reader contracts for the Space command tests.

use super::*;

use crate::config::Storage;
use neha_record_sql::store::read::RunListQuery;
use serde_json::json;

/// The PostgreSQL fixture metadata and direct SQL used by one reader contract.
pub(super) struct PgReader {
    home: Home,
    pool: Arc<sqlx::PgPool>,
    space: Id,
    schema: String,
    url: String,
}

impl PgReader {
    pub(super) async fn set_run_usage(&self, run: Id, uncached_input: i64) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE runs SET usage_uncached_input = $2 \
                     WHERE space_id = $1 AND run_id = $3",
        )
        .bind(*self.space.as_uuid())
        .bind(uncached_input)
        .bind(run.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn set_run_started_null(&self, run: Id) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET started_at = NULL WHERE space_id = $1 AND run_id = $2")
            .bind(*self.space.as_uuid())
            .bind(run.to_string())
            .execute(tx.conn_mut())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn set_standing_firing_details(&self, work: Id, scheduled_at: i64) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE standing_firings \
                     SET run_status = 'failed', run_error = 'private run failure' \
                     WHERE space_id = $1 AND work_id = $2 AND scheduled_at = $3",
        )
        .bind(*self.space.as_uuid())
        .bind(work.to_string())
        .bind(scheduled_at)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn refresh_usage_totals(&self) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        neha_record_sql::store::postgres::rebuild_usage_totals_in_transaction(
            tx.conn_mut(),
            self.space,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn set_bot_usage_total_uncached(&self, bot: Id, hi: i64, lo: i64) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE bot_usage_totals \
                     SET uncached_input_hi = $2, uncached_input_lo = $3 \
                     WHERE space_id = $1 AND bot_id = $4",
        )
        .bind(*self.space.as_uuid())
        .bind(hi)
        .bind(lo)
        .bind(bot.to_string())
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn corrupt_standing_firing(&self, work: Id, scheduled_at: i64) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE standing_firings SET outcome_json = '{not json' \
                     WHERE space_id = $1 AND work_id = $2 AND scheduled_at = $3",
        )
        .bind(*self.space.as_uuid())
        .bind(work.to_string())
        .bind(scheduled_at)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn run_query_plans(
        &self,
    ) -> (String, String, String, String, String, String, String) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_read(&self.pool, self.space)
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
            self.space,
            "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND acting_id = $2 AND subagent IS NULL \
                       AND status IN ('succeeded', 'failed', 'cancelled') \
                     ORDER BY COALESCE(started_seq, seq) DESC LIMIT 2",
            vec!["acting".to_owned()],
        )
        .await;
        let subagent = plan(
            tx.conn_mut(),
            self.space,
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
            self.space,
            "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND chat_id = $2 AND thread_id IS NULL \
                       AND bot_id = $3 AND acting_id = $4 AND subagent IS NOT NULL",
            vec!["chat".to_owned(), "bot".to_owned(), "acting".to_owned()],
        )
        .await;
        let approvals_run = plan(
            tx.conn_mut(),
            self.space,
            "EXPLAIN (FORMAT TEXT) SELECT approval_id FROM approvals \
                     WHERE space_id = $1 AND run_id = $2",
            vec!["run".to_owned()],
        )
        .await;
        let chat_thread = plan(
            tx.conn_mut(),
            self.space,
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
        let admin = neha_record_sql::postgres::test_admin_pool(&self.url, &self.schema)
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
        .bind(*self.space.as_uuid())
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
        .bind(*self.space.as_uuid())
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
            self.space,
            "EXPLAIN (FORMAT TEXT) SELECT run_id FROM runs \
                     WHERE space_id = $1 AND subagent_parent = $2 AND subagent IS NOT NULL",
            vec!["parent-42".to_owned()],
        )
        .await;
        let file_sha256 = plan(
            &mut atx,
            self.space,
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

/// The direct SQL a PostgreSQL projection contract runs on its Store.
pub(super) struct PgProjectionReader {
    pool: Arc<sqlx::PgPool>,
    space: Id,
}

impl PgProjectionReader {
    pub(super) async fn set_standing_firing_seq(
        &self,
        work: Id,
        scheduled_at: i64,
        seq: Option<i64>,
    ) {
        let mut tx = neha_sql::db::ScopedPgTx::begin_space_tx(&self.pool, self.space)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE standing_firings SET seq = $2 \
                     WHERE space_id = $1 AND work_id = $3 AND scheduled_at = $4",
        )
        .bind(*self.space.as_uuid())
        .bind(seq)
        .bind(work.to_string())
        .bind(scheduled_at)
        .execute(tx.conn_mut())
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    pub(super) async fn automation_firing_seqs(&self, work: Id) -> Vec<(i64, Option<i64>)> {
        let mut tx = neha_sql::db::ScopedPgTx::begin_read(&self.pool, self.space)
            .await
            .unwrap();
        let rows = sqlx::query(
            "SELECT scheduled_at, seq FROM standing_firings \
                     WHERE space_id = $1 AND work_id = $2 ORDER BY scheduled_at",
        )
        .bind(*self.space.as_uuid())
        .bind(work.to_string())
        .fetch_all(tx.conn_mut())
        .await
        .unwrap();
        rows.iter()
            .map(|row| (row.get("scheduled_at"), row.get("seq")))
            .collect()
    }
}

impl ProjectionFixture {
    async fn postgres() -> Option<Self> {
        let url = neha_record_sql::postgres::test_database_url()?;
        let (pool, _schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let space = Id::new();
        let record = Arc::new(Store::from_postgres(Arc::new(
            neha_record_sql::store::postgres::PostgresStore::open((*pool).clone(), space)
                .await
                .unwrap(),
        )));
        let projected = record.open_projected().await.unwrap();
        Some(Self {
            _directory: directory,
            projected,
            backend: ProjectionBackend::Postgres(Arc::new(PgProjectionReader { pool, space })),
        })
    }
}

/// A PostgreSQL reader fixture with the server and the data it seeded.
struct PgFixture {
    fixture: Fixture,
    pg: Arc<PgReader>,
}

impl std::ops::Deref for PgFixture {
    type Target = Fixture;

    fn deref(&self) -> &Self::Target {
        &self.fixture
    }
}

impl PgFixture {
    async fn postgres() -> Option<Self> {
        let url = neha_record_sql::postgres::test_database_url()?;
        let (pool, schema) = neha_record_sql::postgres::test_pool_shared_space(&url)
            .await
            .unwrap();
        Some(Self::open(url, pool, schema).await)
    }

    /// Opens an isolated schema for a contract that runs schema DDL.
    async fn postgres_isolated() -> Option<Self> {
        let url = neha_record_sql::postgres::test_database_url()?;
        let (pool, schema) = neha_record_sql::postgres::test_pool(&url).await.unwrap();
        Some(Self::open(url, pool, schema).await)
    }

    async fn open(url: String, pool: Arc<sqlx::PgPool>, schema: String) -> Self {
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
        let pg = Arc::new(PgReader {
            home,
            pool,
            space,
            schema,
            url,
        });
        Self {
            fixture: Fixture {
                _directory: directory,
                running,
                backend: FixtureBackend::Postgres(Arc::clone(&pg)),
            },
            pg,
        }
    }

    async fn shutdown(self) {
        self.fixture.shutdown().await;
    }

    async fn shutdown_and_drop_schema(self) {
        let (url, schema) = (self.pg.url.clone(), self.pg.schema.clone());
        self.fixture.shutdown().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    /// Stops and reopens one PostgreSQL Space on the same Home and Space id.
    async fn restart_postgres(self) -> Self {
        let Self { fixture, pg } = self;
        let Fixture {
            _directory,
            running,
            ..
        } = fixture;
        running.shutdown().await;
        let control = neha_record_sql::postgres::control_pool_from(&pg.pool)
            .await
            .unwrap();
        let server = Arc::new(
            crate::test_support::server::open_postgres_with_clock(
                pg.home.clone(),
                (*pg.pool).clone(),
                control,
                pg.space,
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
            pg.home.root().to_path_buf(),
        )
        .await
        .unwrap();
        let fixture = Fixture {
            _directory,
            running,
            backend: FixtureBackend::Postgres(Arc::clone(&pg)),
        };
        Self { fixture, pg }
    }

    async fn assert_wrong_space_is_invisible(&self, foreign_chat: Id) {
        let _pool = &self.pg.pool;
        let space = &self.pg.space;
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

#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_search_trgm_contract() {
    let Some(fixture) = PgFixture::postgres_isolated().await else {
        return;
    };
    let _pool = &fixture.pg.pool;
    let space = &fixture.pg.space;
    let url = &fixture.pg.url;
    let schema = &fixture.pg.schema;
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
async fn postgres_projection_content_readers_contract() {
    let Some(fixture) = PgFixture::postgres().await else {
        return;
    };
    content_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_board_readers_contract() {
    let Some(fixture) = PgFixture::postgres().await else {
        return;
    };
    board_readers_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_bot_file_download_contract() {
    let Some(fixture) = PgFixture::postgres().await else {
        return;
    };
    bot_file_download_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn postgres_large_files_and_bot_invitation_cards_wait_for_the_reader_floor() {
    use crate::commands::{management::invitation_card_landing, prepare_file_stream};

    let Some(fixture) = PgFixture::postgres_isolated().await else {
        return;
    };
    let url = &fixture.pg.url;
    let schema = &fixture.pg.schema;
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
    assert!(
        quota
            .reserve(context.store().backend(), limit)
            .await
            .is_ok()
    );
    let known = quota
        .reserve(context.store().backend(), limit + 1)
        .await
        .unwrap_err();
    assert_eq!(known.code(), ErrorCode::Unavailable);
    let stream = futures_util::stream::iter([Ok(bytes::Bytes::from(vec![0; limit as usize + 1]))]);
    let streamed = prepare_file_stream(
        &context.chats_env(),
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
    assert!(
        quota
            .reserve(context.store().backend(), limit + 1)
            .await
            .is_ok()
    );
    assert!(
        invitation_card_landing(&fixture.running().server.plane, owner, "bot", bot)
            .await
            .is_ok()
    );
    drop(context);
    admin.close().await;
    fixture.shutdown_and_drop_schema().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_run_readers_contract() {
    // The contract asserts planner index selection, which reads table
    // statistics; accumulated rows in the shared schema can change the plan.
    let Some(fixture) = PgFixture::postgres_isolated().await else {
        return;
    };
    run_contract(&fixture).await;
    fixture.assert_wrong_space_is_invisible(Id::new()).await;
    fixture.shutdown_and_drop_schema().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_usage_summary_contract() {
    let Some(fixture) = PgFixture::postgres_isolated().await else {
        return;
    };
    usage_summary_contract(&fixture).await;
    fixture.shutdown_and_drop_schema().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_usage_contract() {
    let Some(fixture) = PgFixture::postgres_isolated().await else {
        return;
    };
    usage_contract(&fixture).await;
    fixture.shutdown_and_drop_schema().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_projection_standing_history_contract() {
    let Some(fixture) = ProjectionFixture::postgres().await else {
        return;
    };
    automation_history_projection_contract(&fixture).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_standing_history_command_contract() {
    let Some(fixture) = PgFixture::postgres().await else {
        return;
    };
    automation_history_command_contract(&fixture).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn postgres_ssh_computer_keeps_its_sealed_credential_across_a_restart() {
    use neha::record::ComputerSharing;
    use neha::surface::{ComputerSshCreate, ComputerSshProbe, SshAuthInput};

    use crate::test_support::ssh::MockSshServer;

    let Some(fixture) = PgFixture::postgres().await else {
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

#[tokio::test(flavor = "multi_thread")]
async fn message_pagination_previews_and_bounded_reads_postgres() {
    let Some(fixture) = PgFixture::postgres().await else {
        return;
    };
    assert_message_pagination_previews_and_bounded_reads(&fixture).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn skill_save_cards_skip_last_message_preview_postgres() {
    let Some(fixture) = PgFixture::postgres().await else {
        return;
    };
    assert_skill_save_cards_skip_last_message_preview(&fixture).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_workspace_dir_reservations_postgres() {
    let Some(fixture) = PgFixture::postgres().await else {
        return;
    };
    assert_bot_workspace_dir_reservations(&fixture).await;
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_limits_update_waits_for_schema_80_readers() {
    use neha::surface::{CommandCall, SpaceLimitPatch, SpaceLimitsUpdate};

    let Some(fixture) = PgFixture::postgres_isolated().await else {
        return;
    };
    let admin = neha_record_sql::postgres::test_admin_pool(&fixture.pg.url, &fixture.pg.schema)
        .await
        .unwrap();
    let owner = owner(&fixture).await;
    let raise = CommandCall::SpaceLimitsUpdate(SpaceLimitsUpdate {
        max_concurrent_runs_per_bot: SpaceLimitPatch::Set(4),
        max_concurrent_subagents: SpaceLimitPatch::Keep,
        automations_concurrent: SpaceLimitPatch::Keep,
    });

    sqlx::query("UPDATE neha_schema SET min_reader_version = 79")
        .execute(&admin)
        .await
        .unwrap();
    let error = match fixture.command(&owner, raise.clone()).await {
        Ok(_) => panic!("a schema 79 PostgreSQL reader floor refuses limit writes"),
        Err(error) => error,
    };
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert!(
        error.message().contains("migrate-schema --contract"),
        "{error:?}"
    );

    sqlx::query("UPDATE neha_schema SET min_reader_version = 80")
        .execute(&admin)
        .await
        .unwrap();
    let updated = fixture.command_ok(&owner, raise).await;
    assert_eq!(updated["limits"]["max_concurrent_runs_per_bot"]["value"], 4);
    assert_eq!(
        updated["limits"]["max_concurrent_runs_per_bot"]["source"],
        "space"
    );

    admin.close().await;
    fixture.shutdown_and_drop_schema().await;
}
