use anyhow::{Context as _, Result};
use neha::id::Id;
use neha::schema::{
    BACKGROUND_PROCESS_ORIGIN_RUN_SCHEMA_VERSION, COMMAND_ACTOR_SCHEMA_VERSION,
    COMPUTER_APP_POLICY_SCHEMA_VERSION, DEFERRED_WAKES_SCHEMA_VERSION, EVENT_FACTS_SCHEMA_VERSION,
    MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION, MEMORY_TOMBSTONES_SCHEMA_VERSION,
    MESSAGE_SOURCE_CHANNEL_SCHEMA_VERSION, READ_WATERMARKS_SCHEMA_VERSION,
    SPACE_LIMITS_SCHEMA_VERSION, TASK_STATUS_HONESTY_SCHEMA_VERSION, THREAD_ARCHIVE_SCHEMA_VERSION,
    UNIFIED_GROUP_TASK_SCHEMA_VERSION, WEB_SEARCH_SCHEMA_VERSION, WORK_PLAN_SCHEMA_VERSION,
    WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION,
};
use neha_deployment::test_support::postgres::{
    HOST_SCHEMA_VERSION, OLDEST_SUPPORTED_SPACE_VERSION, RETIRED_V39_TABLES, V37_TABLES,
};
use neha_record_sql::schema::{
    BOT_TEMPLATE_LINKS_SCHEMA_VERSION, BOT_USAGE_TOTALS_SCHEMA_VERSION,
    BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION, CODING_CONVERSATION_SCHEMA_VERSION,
    COMPUTER_UPDATE_POLICY_SCHEMA_VERSION, DIGEST_WATERMARKS_SCHEMA_VERSION,
    P2P_PEERS_SCHEMA_VERSION, SCHEMA_VERSION, V54_TABLE_RENAMES,
};
use reqwest::Client;
use serde_json::json;
use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPool};
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use tempfile::TempDir;

use super::pg_test;
use super::support::{Process, cli, cli_stdout, process_log};
use super::{BINARY, cluster_env, database_url};

// Only the Space schema is always exactly one version behind.
const OLD_BINARY_SCHEMA_VERSION: i64 = SCHEMA_VERSION - 1;

const CREATE_RETIRED_SPACE_ENTITIES_SQL: &str = "\
    CREATE TABLE IF NOT EXISTS space_entities \
    (space_id UUID NOT NULL, kind TEXT NOT NULL, entity_id TEXT NOT NULL, \
     dto_version INTEGER NOT NULL, data_json TEXT NOT NULL, updated_seq BIGINT NOT NULL, \
     PRIMARY KEY(space_id, kind, entity_id));\n\
    CREATE INDEX IF NOT EXISTS space_entities_kind_seq \
      ON space_entities(space_id, kind, updated_seq);\n\
    CREATE INDEX IF NOT EXISTS space_entities_entity_c \
      ON space_entities(space_id, kind, entity_id COLLATE \"C\");\n\
    ALTER TABLE space_entities ENABLE ROW LEVEL SECURITY;\n\
    ALTER TABLE space_entities FORCE ROW LEVEL SECURITY;\n\
    DROP POLICY IF EXISTS neha_space_isolation ON space_entities;\n\
    CREATE POLICY neha_space_isolation ON space_entities \
    USING (space_id = neha_current_space_id()) \
    WITH CHECK (space_id = neha_current_space_id());\n\
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE space_entities TO neha_runtime;\n";

const CREATE_RETIRED_MESSAGE_CURSORS_SQL: &str = "\
    CREATE TABLE IF NOT EXISTS proj_message_cursors \
    (space_id UUID NOT NULL, chat_id TEXT NOT NULL, message_id TEXT NOT NULL, \
     seq BIGINT NOT NULL, at BIGINT NOT NULL, thread_id TEXT, bot_id TEXT, \
     author TEXT NOT NULL, reply_to_id TEXT, handoff_json TEXT, text TEXT NOT NULL, \
     file_id TEXT, card_json TEXT, PRIMARY KEY(space_id, chat_id, message_id, seq));\n\
    CREATE INDEX IF NOT EXISTS proj_message_cursors_chat_seq \
      ON proj_message_cursors(space_id, chat_id, seq);\n\
    CREATE INDEX IF NOT EXISTS proj_message_cursors_chat_thread_seq \
      ON proj_message_cursors(space_id, chat_id, thread_id, seq);\n\
    ALTER TABLE proj_message_cursors ENABLE ROW LEVEL SECURITY;\n\
    ALTER TABLE proj_message_cursors FORCE ROW LEVEL SECURITY;\n\
    DROP POLICY IF EXISTS neha_space_isolation ON proj_message_cursors;\n\
    CREATE POLICY neha_space_isolation ON proj_message_cursors \
    USING (space_id = neha_current_space_id()) \
    WITH CHECK (space_id = neha_current_space_id());\n\
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE proj_message_cursors TO neha_runtime;\n";

const CREATE_RETIRED_V39_SQL: &str = "\
    CREATE TABLE IF NOT EXISTS tokens (space_id UUID NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, token_hash));\n\
    CREATE TABLE IF NOT EXISTS sessions (space_id UUID NOT NULL, id TEXT NOT NULL, token_hash BYTEA NOT NULL, account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, created_at BIGINT NOT NULL, last_seen BIGINT NOT NULL, passkey_id BYTEA, PRIMARY KEY(space_id, id));\n\
    CREATE UNIQUE INDEX IF NOT EXISTS sessions_token ON sessions(space_id, token_hash);\n\
    CREATE INDEX IF NOT EXISTS sessions_account ON sessions(space_id, account_id);\n\
    CREATE TABLE IF NOT EXISTS device_logins (space_id UUID NOT NULL, device_id TEXT NOT NULL, code_hash BYTEA NOT NULL, poll_hash BYTEA NOT NULL, token_hash BYTEA NOT NULL, client TEXT NOT NULL, source TEXT NOT NULL DEFAULT '', created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, tries BIGINT NOT NULL, owner TEXT, command TEXT, denied_at BIGINT, PRIMARY KEY(space_id, device_id));\n\
    CREATE UNIQUE INDEX IF NOT EXISTS device_logins_unclaimed_code_live ON device_logins(space_id, code_hash) WHERE owner IS NULL AND denied_at IS NULL;\n\
    CREATE UNIQUE INDEX IF NOT EXISTS device_logins_command ON device_logins(space_id, command) WHERE command IS NOT NULL;\n\
    CREATE TABLE IF NOT EXISTS invitations (space_id UUID NOT NULL, id TEXT NOT NULL, secret_hash BYTEA NOT NULL, created_by TEXT NOT NULL, created_at BIGINT NOT NULL, expires_at BIGINT NOT NULL, claimed_by TEXT, label TEXT NOT NULL DEFAULT '', PRIMARY KEY(space_id, id));\n\
    CREATE UNIQUE INDEX IF NOT EXISTS invitations_secret ON invitations(space_id, secret_hash);\n\
    CREATE INDEX IF NOT EXISTS invitations_expires_at ON invitations(space_id, expires_at);\n\
    CREATE TABLE IF NOT EXISTS invitation_notices (space_id UUID NOT NULL, command_id TEXT NOT NULL, event_command TEXT NOT NULL, author TEXT NOT NULL, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, command_id));\n\
    CREATE TABLE IF NOT EXISTS authenticators (space_id UUID NOT NULL, account_id TEXT NOT NULL, sealed BYTEA NOT NULL, confirmed BIGINT NOT NULL, last_step BIGINT NOT NULL DEFAULT -1, created_at BIGINT NOT NULL, PRIMARY KEY(space_id, account_id));\n\
    CREATE TABLE IF NOT EXISTS passkeys (space_id UUID NOT NULL, credential_id BYTEA NOT NULL, account_id TEXT NOT NULL, passkey TEXT NOT NULL, created_at BIGINT NOT NULL, name TEXT, PRIMARY KEY(space_id, credential_id));\n\
    CREATE INDEX IF NOT EXISTS passkeys_account ON passkeys(space_id, account_id);\n";

const CREATE_SPACE_SNAPSHOTS_SQL: &str = "\
    CREATE TABLE IF NOT EXISTS space_snapshots \
    (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, \
     state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL);\n\
    ALTER TABLE space_snapshots ENABLE ROW LEVEL SECURITY;\n\
    ALTER TABLE space_snapshots FORCE ROW LEVEL SECURITY;\n\
    DROP POLICY IF EXISTS neha_space_isolation ON space_snapshots;\n\
    CREATE POLICY neha_space_isolation ON space_snapshots \
    USING (space_id = neha_current_space_id()) \
    WITH CHECK (space_id = neha_current_space_id());\n\
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE space_snapshots TO neha_runtime;\n";

struct Rollout {
    _root: TempDir,
    runtime: PgPool,
    admin: PgPool,
    schema: String,
    runtime_url: String,
    admin_url: String,
    old_binary: PathBuf,
    old_host: i64,
    s3_endpoint: Option<String>,
}

impl Rollout {
    async fn start() -> Result<Self> {
        Self::start_with_space_version(OLD_BINARY_SCHEMA_VERSION).await
    }

    async fn start_with_space_version(space_version: i64) -> Result<Self> {
        let base_url = std::env::var("NEHA_TEST_DATABASE_URL")
            .context("NEHA_TEST_DATABASE_URL is required for the schema rollout tests")?;
        let old_binary = std::env::var_os("NEHA_TEST_OLD_BINARY")
            .map(PathBuf::from)
            .context("NEHA_TEST_OLD_BINARY must name the real N-1 binary")?;
        let old_host: i64 = include_str!("../../../../eng/chaos-baseline.lock")
            .lines()
            .find_map(|line| line.strip_prefix("host_schema = "))
            .context("missing host_schema in the generated chaos baseline")?
            .parse()?;
        let s3_endpoint = std::env::var("NEHA_TEST_S3_ENDPOINT").ok();
        let root = TempDir::new()?;
        let (runtime, schema) = pg_test::test_pool(&base_url).await?;
        let admin = pg_test::test_admin_pool(&base_url, &schema).await?;
        let runtime_url = database_url(&base_url, &schema, "neha_runtime", "neha_runtime");
        let admin_url = database_url(&base_url, &schema, "", "");

        // The fixture starts from the current layout and rewinds the
        // additive objects the requested baseline predates: schema 71 predates
        // the schema 72 message source column, schema 70 predates
        // the schema 71 coding-conversation columns, schema 69 predates the
        // schema 70 `bot_workspace_dir_reservations` table, schema 68 predates
        // the schema 69 usage-total tables and `runs_started_at` index, schema
        // 67 predates the schema 68 update policy, schema 65 predates the
        // schema 66 web-search columns, schema 64 predates `bot_template_links`,
        // schema 63 predates `p2p_peers`, and schema 62 predates
        // `digest_watermarks` as well. Every supported baseline already carries
        // the schema 67 lookup indexes and the schema 62
        // `runs_active_bot_chat` index the old binary validates before expand,
        // so the N-1 binary can start on the fixture before expand.
        if space_version < BOT_TEMPLATE_LINKS_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS bot_template_links")
                .execute(&admin)
                .await?;
            sqlx::query("ALTER TABLE bots DROP COLUMN IF EXISTS starter_prompts_json")
                .execute(&admin)
                .await?;
        }
        if space_version < P2P_PEERS_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS p2p_peers")
                .execute(&admin)
                .await?;
        }
        if space_version < DIGEST_WATERMARKS_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS digest_watermarks")
                .execute(&admin)
                .await?;
        }
        if space_version < WEB_SEARCH_SCHEMA_VERSION {
            for statement in [
                "ALTER TABLE space_settings DROP COLUMN IF EXISTS web_search_json",
                "ALTER TABLE user_preferences DROP COLUMN IF EXISTS web_search_json",
                "ALTER TABLE runs DROP COLUMN IF EXISTS usage_web_search_requests",
                "ALTER TABLE usage_records DROP COLUMN IF EXISTS web_search_requests",
            ] {
                sqlx::query(statement).execute(&admin).await?;
            }
        }
        if space_version < COMPUTER_UPDATE_POLICY_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE computers DROP COLUMN IF EXISTS update_policy")
                .execute(&admin)
                .await?;
        }
        if space_version < BOT_USAGE_TOTALS_SCHEMA_VERSION {
            for table in ["bot_usage_totals", "bot_usage_cost_totals"] {
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE IF EXISTS {table}")))
                    .execute(&admin)
                    .await?;
            }
            sqlx::query("DROP INDEX IF EXISTS runs_started_at")
                .execute(&admin)
                .await?;
        }
        if space_version < BOT_WORKSPACE_DIR_RESERVATIONS_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS bot_workspace_dir_reservations")
                .execute(&admin)
                .await?;
        }
        if space_version < MESSAGE_SOURCE_CHANNEL_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE messages DROP COLUMN IF EXISTS source_channel")
                .execute(&admin)
                .await?;
        }
        if space_version < UNIFIED_GROUP_TASK_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE tasks DROP COLUMN IF EXISTS title")
                .execute(&admin)
                .await?;
            sqlx::query("ALTER TABLE groups DROP COLUMN IF EXISTS archived")
                .execute(&admin)
                .await?;
        }
        if space_version < READ_WATERMARKS_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS read_watermarks")
                .execute(&admin)
                .await?;
        }
        if space_version < MEMORY_TOMBSTONES_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS memory_tombstones")
                .execute(&admin)
                .await?;
        }
        if space_version < EVENT_FACTS_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS run_steers")
                .execute(&admin)
                .await?;
            for statement in [
                "ALTER TABLE tasks DROP COLUMN IF EXISTS external_taint",
                "ALTER TABLE tasks DROP COLUMN IF EXISTS origin_message_id",
                "DROP INDEX IF EXISTS runs_queued_at",
                "ALTER TABLE runs DROP COLUMN IF EXISTS origin_automation_id",
                "ALTER TABLE runs DROP COLUMN IF EXISTS queued_at",
                "ALTER TABLE runs DROP COLUMN IF EXISTS locale",
            ] {
                sqlx::query(statement).execute(&admin).await?;
            }
        }
        if space_version < COMMAND_ACTOR_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE commands DROP COLUMN IF EXISTS actor_id")
                .execute(&admin)
                .await?;
        }
        if space_version < WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION {
            sqlx::query(
                "ALTER TABLE computer_workspace_archives DROP COLUMN IF EXISTS multipart_upload_id",
            )
            .execute(&admin)
            .await?;
        }
        if space_version < SPACE_LIMITS_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE space_settings DROP COLUMN IF EXISTS limits_json")
                .execute(&admin)
                .await?;
        }
        if space_version < TASK_STATUS_HONESTY_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE tasks DROP COLUMN IF EXISTS state_reason")
                .execute(&admin)
                .await?;
            sqlx::query("ALTER TABLE tasks DROP COLUMN IF EXISTS state_history_json")
                .execute(&admin)
                .await?;
        }
        if space_version < COMPUTER_APP_POLICY_SCHEMA_VERSION {
            for column in ["app_grants_json", "require_foreground_consent"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE computers DROP COLUMN IF EXISTS {column}"
                )))
                .execute(&admin)
                .await?;
            }
        }
        if space_version < DEFERRED_WAKES_SCHEMA_VERSION {
            sqlx::query("DROP TABLE IF EXISTS deferred_wakes")
                .execute(&admin)
                .await?;
        }
        if space_version < THREAD_ARCHIVE_SCHEMA_VERSION {
            for statement in [
                "DROP INDEX IF EXISTS threads_group_archived_activity",
                "DROP INDEX IF EXISTS tasks_group_archived",
                "ALTER TABLE threads DROP COLUMN IF EXISTS archived_at",
                "ALTER TABLE tasks DROP COLUMN IF EXISTS archived_at",
                "ALTER TABLE tasks DROP COLUMN IF EXISTS state_changed_at",
            ] {
                sqlx::query(statement).execute(&admin).await?;
            }
        }
        if space_version < MCP_USER_OAUTH_CLIENTS_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE mcps DROP COLUMN IF EXISTS user_oauth_clients_json")
                .execute(&admin)
                .await?;
        }
        if space_version < WORK_PLAN_SCHEMA_VERSION {
            for statement in [
                "ALTER TABLE threads DROP COLUMN IF EXISTS plan_json",
                "ALTER TABLE threads DROP COLUMN IF EXISTS plan_updated_at",
                "ALTER TABLE threads DROP COLUMN IF EXISTS plan_updated_by",
                "ALTER TABLE chats DROP COLUMN IF EXISTS work_plan_json",
                "ALTER TABLE chats DROP COLUMN IF EXISTS work_plan_updated_at",
            ] {
                sqlx::query(statement).execute(&admin).await?;
            }
        }
        if space_version < BACKGROUND_PROCESS_ORIGIN_RUN_SCHEMA_VERSION {
            sqlx::query("ALTER TABLE background_processes DROP COLUMN IF EXISTS origin_run_id")
                .execute(&admin)
                .await?;
            sqlx::query(
                "ALTER TABLE background_processes DROP COLUMN IF EXISTS externally_tainted",
            )
            .execute(&admin)
            .await?;
        }
        if space_version < CODING_CONVERSATION_SCHEMA_VERSION {
            for column in ["agent_tool", "agent_session_id", "conversation_snapshot"] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "ALTER TABLE background_processes DROP COLUMN IF EXISTS {column}"
                )))
                .execute(&admin)
                .await?;
            }
        }
        let mut setup_sql = String::from(CREATE_RETIRED_V39_SQL);
        for table in RETIRED_V39_TABLES {
            setup_sql.push_str(&format!(
                "ALTER TABLE {table} ENABLE ROW LEVEL SECURITY;\n\
                 ALTER TABLE {table} FORCE ROW LEVEL SECURITY;\n\
                 DROP POLICY IF EXISTS neha_space_isolation ON {table};\n\
                 CREATE POLICY neha_space_isolation ON {table} \
                 USING (space_id = neha_current_space_id()) \
                 WITH CHECK (space_id = neha_current_space_id());\n\
                 GRANT SELECT, INSERT, UPDATE, DELETE ON TABLE {table} TO neha_runtime;\n"
            ));
        }
        if space_version == OLDEST_SUPPORTED_SPACE_VERSION {
            setup_sql.push_str(CREATE_SPACE_SNAPSHOTS_SQL);
        }
        // Plant `proj_message_cursors` and `space_entities` as pre-contract
        // retired tables so expand preserves them and contract drops them.
        setup_sql.push_str(CREATE_RETIRED_MESSAGE_CURSORS_SQL);
        setup_sql.push_str(CREATE_RETIRED_SPACE_ENTITIES_SQL);
        sqlx::raw_sql(sqlx::AssertSqlSafe(setup_sql))
            .execute(&admin)
            .await?;
        // Rewind Host objects only when the pinned binary predates them.
        if old_host < 24 {
            for (name, _) in neha_host::store::schema::SESSION_INDEXES {
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {name}")))
                    .execute(&admin)
                    .await?;
            }
        }
        if old_host < 23 {
            for (name, _) in neha_host::store::schema::PUSH_RELAY_INDEXES {
                sqlx::query(sqlx::AssertSqlSafe(format!("DROP INDEX IF EXISTS {name}")))
                    .execute(&admin)
                    .await?;
            }
        }
        if old_host < 22 {
            sqlx::query(
                "ALTER TABLE host_deployment_config DROP COLUMN IF EXISTS catalog_credits_per_usd",
            )
            .execute(&admin)
            .await?;
        }
        if old_host < 21 {
            for statement in [
                "DROP TABLE IF EXISTS push_relay_messages",
                "DROP TABLE IF EXISTS push_relay_channels",
            ] {
                sqlx::query(sqlx::AssertSqlSafe(statement))
                    .execute(&admin)
                    .await?;
            }
        }
        if old_host < 20 {
            for statement in [
                "DROP TABLE IF EXISTS host_account_credit_grants",
                "DROP TABLE IF EXISTS host_account_credits",
                "DROP INDEX IF EXISTS host_deployment_usage_account_created",
                "DROP INDEX IF EXISTS host_deployment_compute_usage_account_created",
                "ALTER TABLE host_deployment_usage DROP COLUMN IF EXISTS account_id",
                "ALTER TABLE host_deployment_compute_usage DROP COLUMN IF EXISTS account_id",
            ] {
                sqlx::query(sqlx::AssertSqlSafe(statement))
                    .execute(&admin)
                    .await?;
            }
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(space_version)
            .execute(&admin)
            .await?;
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(old_host)
            .execute(&admin)
            .await?;
        Ok(Self {
            _root: root,
            runtime: (*runtime).clone(),
            admin,
            schema,
            runtime_url,
            admin_url,
            old_binary,
            old_host,
            s3_endpoint,
        })
    }

    fn env(&self, home: &Path) -> Vec<(String, String)> {
        cluster_env(
            home,
            &self.runtime_url,
            "http://127.0.0.1:1",
            "http://127.0.0.1:1",
        )
    }

    async fn start_space(&self, binary: &Path, label: &str) -> Result<Process> {
        let home = self._root.path().join(label);
        self.write_config(&home)?;
        Process::start(
            binary,
            "space",
            &self.env(&home),
            process_log(self._root.path(), label, 0),
        )
    }

    async fn start_host(&self, label: &str) -> Result<Process> {
        let home = self._root.path().join(label);
        self.write_config(&home)?;
        Process::start(
            &self.old_binary,
            "host",
            &self.env(&home),
            process_log(self._root.path(), label, 0),
        )
    }

    fn write_config(&self, home: &Path) -> Result<()> {
        let endpoint = self.s3_endpoint.as_deref().unwrap_or("http://127.0.0.1:9");
        super::support::write_cluster_config(home, endpoint)
    }

    async fn create_space(&self, host: &Process, label: &str) -> Result<Id> {
        let token =
            std::fs::read_to_string(self._root.path().join(label).join("host/operator-token"))?;
        let client = Client::new();
        let root = format!("http://{}", host.addr);
        let setup = client
            .post(format!("{root}/api/host/setup"))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .json(&json!({
                "token": token.trim(),
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery staple",
            }))
            .send()
            .await?;
        let status = setup.status();
        let headers = setup.headers().clone();
        if !status.is_success() {
            anyhow::bail!("Host setup returned {status}: {}", setup.text().await?);
        }
        let cookie = headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.contains("neha_host="))
            .context("Host setup cookie")?
            .split(';')
            .next()
            .context("Host cookie value")?;
        let created = client
            .post(format!("{root}/api/host/spaces"))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("cookie", cookie)
            .json(&json!({"name": "Home", "address": "home"}))
            .send()
            .await?;
        let status = created.status();
        let body: serde_json::Value = created.json().await?;
        anyhow::ensure!(
            status.is_success(),
            "Space create returned {status}: {body}"
        );
        body["space"]["id"]
            .as_str()
            .context("Space id")?
            .parse()
            .map_err(Into::into)
    }

    async fn open_space(&self, space: &Process, space_id: Id) -> Result<()> {
        let client = Client::new();
        let url = format!("http://{}/api/me", space.addr);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let _ = client
                    .get(&url)
                    .header("host", "home.localhost")
                    .send()
                    .await;
                let owner: Option<String> = sqlx::query_scalar(
                    "SELECT cn.pod_addr FROM space_leases sl \
                     JOIN cluster_nodes cn ON cn.pod_id = sl.owner_pod_id \
                     WHERE sl.space_id = $1",
                )
                .bind(space_id.as_uuid())
                .fetch_optional(&self.admin)
                .await?;
                if owner.as_deref() == Some(space.addr.to_string().as_str()) {
                    return Ok::<(), anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("real N-1 Space open deadline")?
    }

    async fn meta_min_reader(&self, space_id: Id) -> Result<i64> {
        let value: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(space_id.as_uuid())
        .fetch_one(&self.admin)
        .await?;
        value.parse().context("Space min_reader_version")
    }

    async fn projection_markers(
        &self,
        space_id: Id,
    ) -> Result<(Option<String>, Option<String>, Option<String>)> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM meta WHERE space_id = $1 AND key IN \
             ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
        )
        .bind(space_id.as_uuid())
        .fetch_all(&self.admin)
        .await?;
        let mut projection_seq = None;
        let mut manifest = None;
        let mut authority = None;
        for (key, value) in rows {
            match key.as_str() {
                "projection_seq" => projection_seq = Some(value),
                "hot_state_manifest_version" => manifest = Some(value),
                "max_authority_kind_version" => authority = Some(value),
                _ => unreachable!("marker query returned an unknown key"),
            }
        }
        Ok((projection_seq, manifest, authority))
    }

    async fn migrate(&self, phase: &str) -> Result<Output> {
        cli(
            Path::new(BINARY),
            &self._root.path().join("credential.json"),
            "unused",
            &["migrate-schema", phase],
            &[
                (
                    "NEHA_PG_INIT_DATABASE_URL".to_owned(),
                    self.admin_url.clone(),
                ),
                ("NEHA_PG_RUNTIME_ROLE".to_owned(), "neha_runtime".to_owned()),
            ],
        )
    }

    async fn versions(&self) -> Result<(i64, i64, i64, i64)> {
        let space: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM neha_schema")
                .fetch_one(&self.admin)
                .await?;
        let host: (i64, i64) =
            sqlx::query_as("SELECT version, min_reader_version FROM host_schema")
                .fetch_one(&self.admin)
                .await?;
        Ok((space.0, space.1, host.0, host.1))
    }

    async fn baseline_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        Ok(
            neha_record_sql::postgres::space_tables_present(&mut conn).await?
                && neha_record_sql::postgres::baseline_space_catalog_present(&mut conn).await?,
        )
    }

    async fn v62_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        neha_record_sql::postgres::clean_space_indexes_valid(&mut conn)
            .await
            .map_err(Into::into)
    }

    /// Pre-expand N-1/N-2 fixtures predate the schema 69 `runs_started_at`
    /// index and the schema 84 archive indexes while still carrying every
    /// schema 67 lookup index.
    async fn old_clean_indexes_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        neha_record_sql::postgres::clean_space_indexes_valid_excluding(
            &mut conn,
            &[
                "runs_started_at",
                "threads_group_archived_activity",
                "tasks_group_archived",
            ],
        )
        .await
        .map_err(Into::into)
    }

    async fn v63_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        Ok(
            neha_record_sql::postgres::space_tables_present(&mut conn).await?
                && neha_record_sql::postgres::v63_schema_present(&mut conn).await?,
        )
    }
    async fn v64_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        Ok(
            neha_record_sql::postgres::space_tables_present(&mut conn).await?
                && neha_record_sql::postgres::v64_schema_present(&mut conn).await?,
        )
    }
    async fn v65_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        Ok(
            neha_record_sql::postgres::space_tables_present(&mut conn).await?
                && neha_record_sql::postgres::v65_schema_present(&mut conn).await?,
        )
    }
    async fn v66_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        Ok(
            neha_record_sql::postgres::space_tables_present(&mut conn).await?
                && neha_record_sql::postgres::v66_schema_present(&mut conn).await?,
        )
    }
    async fn v68_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        Ok(
            neha_record_sql::postgres::space_tables_present(&mut conn).await?
                && neha_record_sql::postgres::v68_schema_present(&mut conn).await?,
        )
    }
    async fn v70_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v70_schema_present(&mut connection).await?)
    }

    async fn v71_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v71_schema_present(&mut connection).await?)
    }

    async fn v72_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v72_schema_present(&mut connection).await?)
    }

    async fn v73_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v73_schema_present(&mut connection).await?)
    }

    async fn v74_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v74_schema_present(&mut connection).await?)
    }

    async fn v75_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v75_schema_present(&mut connection).await?)
    }

    async fn v76_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v76_schema_present(&mut connection).await?)
    }

    async fn v77_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v77_schema_present(&mut connection).await?)
    }

    async fn v78_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v78_schema_present(&mut connection).await?)
    }

    async fn v79_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v79_schema_present(&mut connection).await?)
    }

    async fn v80_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v80_schema_present(&mut connection).await?)
    }

    async fn v81_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v81_schema_present(&mut connection).await?)
    }

    async fn v82_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v82_schema_present(&mut connection).await?)
    }

    async fn v83_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v83_schema_present(&mut connection).await?)
    }

    async fn v84_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v84_schema_present(&mut connection).await?)
    }

    async fn v86_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v86_schema_present(&mut connection).await?)
    }

    async fn v87_objects_present(&self) -> Result<bool> {
        let mut connection = self.admin.acquire().await?;
        Ok(neha_record_sql::postgres::v87_schema_present(&mut connection).await?)
    }

    async fn host_v20_objects_present(&self) -> Result<bool> {
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname IN ('host_account_credits', 'host_account_credit_grants') \
               AND c.relkind IN ('r', 'p')",
        )
        .fetch_one(&self.admin)
        .await?;
        if tables != 2 {
            return Ok(false);
        }
        let columns: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM information_schema.columns \
             WHERE table_schema = current_schema() \
               AND table_name IN ('host_deployment_usage', 'host_deployment_compute_usage') \
               AND column_name = 'account_id'",
        )
        .fetch_one(&self.admin)
        .await?;
        Ok(columns == 2)
    }

    async fn host_v21_objects_present(&self) -> Result<bool> {
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname IN ('push_relay_channels', 'push_relay_messages') \
               AND c.relkind IN ('r', 'p')",
        )
        .fetch_one(&self.admin)
        .await?;
        if tables != 2 {
            return Ok(false);
        }
        let indexes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
               AND c.relname IN ('push_relay_channels_account', 'push_relay_messages_channel') \
               AND i.indisvalid",
        )
        .fetch_one(&self.admin)
        .await?;
        Ok(indexes == 2)
    }

    async fn host_v22_objects_present(&self) -> Result<bool> {
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM information_schema.columns \
               WHERE table_schema = current_schema() \
                 AND table_name = 'host_deployment_config' \
                 AND column_name = 'catalog_credits_per_usd' \
             )",
        )
        .fetch_one(&self.admin)
        .await?;
        Ok(present)
    }

    async fn host_v23_objects_present(&self) -> Result<bool> {
        let names = neha_host::store::schema::PUSH_RELAY_INDEXES.map(|(name, _)| name);
        let valid: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = ANY($1) AND i.indisvalid",
        )
        .bind(names.as_slice())
        .fetch_one(&self.admin)
        .await?;
        Ok(valid == 4)
    }

    async fn host_v24_objects_present(&self) -> Result<bool> {
        let names = neha_host::store::schema::SESSION_INDEXES.map(|(name, _)| name);
        let valid: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pg_catalog.pg_index i \
             JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() AND c.relname = ANY($1) AND i.indisvalid",
        )
        .bind(names.as_slice())
        .fetch_one(&self.admin)
        .await?;
        Ok(valid == 3)
    }

    async fn v69_objects_present(&self) -> Result<bool> {
        let mut conn = self.admin.acquire().await?;
        Ok(
            neha_record_sql::postgres::space_tables_present(&mut conn).await?
                && neha_record_sql::postgres::v69_schema_present(&mut conn).await?,
        )
    }
    async fn cleanup(self) -> Result<()> {
        self.runtime.close().await;
        self.admin.close().await;
        let mut connection = PgConnection::connect(
            &std::env::var("NEHA_TEST_DATABASE_URL")
                .context("NEHA_TEST_DATABASE_URL is required for cleanup")?,
        )
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA {} CASCADE",
            self.schema
        )))
        .execute(&mut connection)
        .await?;
        connection.close().await?;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn expand_keeps_physical_n_minus_one_and_real_old_binary_starts() -> Result<()> {
    let rollout = Rollout::start().await?;
    assert!(
        rollout.baseline_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture must have every baseline object"
    );
    assert!(
        rollout.old_clean_indexes_present().await?,
        "the unexpanded old-binary schema 71 fixture has every clean lookup index"
    );
    assert!(
        rollout.v63_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture must have the schema 63 digest_watermarks table"
    );
    assert!(
        rollout.v64_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture must have the schema 64 p2p_peers table"
    );
    assert!(
        rollout.v65_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture must have the schema 65 bot_template_links table"
    );
    assert!(
        rollout.v66_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture must have the schema 66 web-search columns"
    );
    assert!(
        rollout.v68_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture already has the schema 68 update_policy column"
    );
    assert!(
        rollout.v69_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture already has the schema 69 usage-total objects"
    );
    assert!(
        rollout.v70_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture already has the schema 70 reservation table"
    );
    assert!(
        rollout.v71_objects_present().await?,
        "the unexpanded old-binary schema 71 fixture already has the schema 71 conversation columns"
    );
    assert!(
        rollout.v72_objects_present().await?,
        "the unexpanded old-binary schema 72 fixture already has the schema 72 message source column"
    );
    assert!(
        rollout.v73_objects_present().await?,
        "the unexpanded old-binary schema 73 fixture already has the schema 73 task title and group archived columns"
    );
    assert!(
        rollout.v74_objects_present().await?,
        "the unexpanded old-binary schema 74 fixture already has the schema 74 read_watermarks table"
    );
    assert!(
        rollout.v75_objects_present().await?,
        "the old binary requires the schema 75 background process columns"
    );
    assert!(
        rollout.v76_objects_present().await?,
        "the old binary carries the schema 76 Memory tombstone projection"
    );
    assert!(
        rollout.v77_objects_present().await?,
        "the N-1 binary carries the schema 77 event-fact columns and run_steers table"
    );
    assert!(
        rollout.v78_objects_present().await?,
        "the N-1 binary carries the schema 78 command actor column"
    );
    assert!(
        rollout.v79_objects_present().await?,
        "the N-1 binary carries the schema 79 Workspace archive multipart upload column"
    );
    assert!(
        rollout.v80_objects_present().await?,
        "the N-1 binary carries the schema 80 space limits column"
    );
    assert!(
        rollout.v81_objects_present().await?,
        "the N-1 binary carries the schema 81 Task state columns"
    );
    assert!(
        rollout.v82_objects_present().await?,
        "the N-1 binary carries the schema 82 application policy columns"
    );
    assert!(
        rollout.v83_objects_present().await?,
        "the N-1 binary carries the schema 83 deferred_wakes table"
    );
    assert!(
        rollout.v84_objects_present().await?,
        "the N-1 binary carries the schema 84 thread/task archive columns"
    );
    assert!(
        rollout.v86_objects_present().await?,
        "the N-1 schema 86 fixture carries the schema 86 per-member MCP OAuth client column"
    );
    assert!(
        !rollout.v87_objects_present().await?,
        "the N-1 schema 86 fixture predates the schema 87 work progress columns"
    );
    let old_host = rollout.old_host;
    assert_eq!(
        rollout.host_v20_objects_present().await?,
        old_host >= 20,
        "Host 20 Account-credit objects"
    );
    assert_eq!(
        rollout.host_v21_objects_present().await?,
        old_host >= 21,
        "Host 21 Push Relay objects"
    );
    assert_eq!(
        rollout.host_v22_objects_present().await?,
        old_host >= 22,
        "Host 22 catalog_credits_per_usd column"
    );
    assert_eq!(rollout.host_v23_objects_present().await?, old_host >= 23);
    assert_eq!(rollout.host_v24_objects_present().await?, old_host >= 24);
    let output = cli_stdout(&rollout.migrate("--expand").await?)?;
    assert!(
        output.contains(&format!(
            "Space schema: {}; minimum reader: {}",
            OLD_BINARY_SCHEMA_VERSION, OLD_BINARY_SCHEMA_VERSION
        )),
        "{output}"
    );
    assert!(
        output.contains(&format!(
            "Host schema: {old_host}; minimum reader: {old_host}"
        )),
        "{output}"
    );
    assert_eq!(
        rollout.versions().await?,
        (
            OLD_BINARY_SCHEMA_VERSION,
            OLD_BINARY_SCHEMA_VERSION,
            old_host,
            old_host
        )
    );
    for table in RETIRED_V39_TABLES
        .into_iter()
        .chain(["proj_message_cursors", "space_entities"])
    {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(present, "expand must keep retired {table} until contract");
    }
    assert!(
        rollout.baseline_objects_present().await?,
        "expand must keep every baseline object"
    );
    assert!(
        rollout.v62_objects_present().await?,
        "expand must install the schema 67 lookup indexes and keep clean indexes valid"
    );
    assert!(
        rollout.v63_objects_present().await?,
        "expand must keep the schema 63 digest_watermarks table"
    );
    assert!(
        rollout.v64_objects_present().await?,
        "expand must keep the schema 64 p2p_peers table"
    );
    assert!(
        rollout.v65_objects_present().await?,
        "expand must keep the schema 65 bot_template_links table"
    );
    assert!(
        rollout.v66_objects_present().await?,
        "expand must install the schema 66 web-search columns"
    );
    assert!(
        rollout.v68_objects_present().await?,
        "expand must keep the schema 68 update_policy column"
    );
    assert!(
        rollout.v69_objects_present().await?,
        "expand must keep the schema 69 usage-total objects"
    );
    assert!(
        rollout.v70_objects_present().await?,
        "expand must keep the schema 70 reservation table"
    );
    assert!(
        rollout.v71_objects_present().await?,
        "expand must keep the schema 71 conversation columns"
    );
    assert!(
        rollout.v72_objects_present().await?,
        "expand must install the schema 72 message source column"
    );
    assert!(
        rollout.v73_objects_present().await?,
        "expand must install the schema 73 task title and group archived columns"
    );
    assert!(
        rollout.v74_objects_present().await?,
        "expand must install the schema 74 read_watermarks table"
    );
    assert!(
        rollout.v75_objects_present().await?,
        "expand must keep the schema 75 background process columns"
    );
    assert!(
        rollout.v76_objects_present().await?,
        "expand must install the Memory tombstone projection"
    );
    assert!(
        rollout.v77_objects_present().await?,
        "expand must install the schema 77 event-fact columns and run_steers table"
    );
    assert!(
        rollout.v78_objects_present().await?,
        "expand must install the schema 78 command actor column"
    );
    assert!(
        rollout.v79_objects_present().await?,
        "expand must install the schema 79 Workspace archive multipart upload column"
    );
    assert!(
        rollout.v80_objects_present().await?,
        "expand must install the schema 80 space limits column"
    );
    assert!(
        rollout.v81_objects_present().await?,
        "expand must install the schema 81 Task state columns"
    );
    assert!(
        rollout.v82_objects_present().await?,
        "expand must install the schema 82 application policy columns"
    );
    assert!(
        rollout.v83_objects_present().await?,
        "expand must install the schema 83 deferred_wakes table"
    );
    assert!(
        rollout.v84_objects_present().await?,
        "expand must install the schema 84 thread/task archive columns"
    );
    assert!(
        rollout.v86_objects_present().await?,
        "expand must install the schema 86 per-member MCP OAuth client column"
    );
    assert!(
        rollout.v87_objects_present().await?,
        "expand must install the schema 87 work progress columns"
    );
    assert!(
        rollout.host_v20_objects_present().await?,
        "expand must install the Host 20 Account-credit objects"
    );
    assert!(
        rollout.host_v21_objects_present().await?,
        "expand must install the Host 21 Push Relay objects"
    );
    assert!(
        rollout.host_v22_objects_present().await?,
        "expand must install the Host 22 catalog_credits_per_usd column"
    );
    assert!(
        rollout.host_v23_objects_present().await?,
        "expand must build the relay indexes"
    );
    assert!(
        rollout.host_v24_objects_present().await?,
        "expand must build the Session indexes"
    );
    let mut old = rollout
        .start_space(&rollout.old_binary, "old-after-expand")
        .await?;
    assert!(
        old.is_running()?,
        "the real N-1 binary started after expand"
    );
    old.stop()?;
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn expand_while_the_real_old_writer_is_live_keeps_it_serving() -> Result<()> {
    let rollout = Rollout::start().await?;
    let mut host = rollout.start_host("old-live-host").await?;
    let space_id = rollout.create_space(&host, "old-live-host").await?;
    let mut old = rollout
        .start_space(&rollout.old_binary, "old-live-space")
        .await?;
    rollout.open_space(&old, space_id).await?;
    assert_eq!(
        rollout.meta_min_reader(space_id).await?,
        OLD_BINARY_SCHEMA_VERSION,
        "the live N-1 Space must keep its pre-retirement reader gate"
    );
    let before = rollout.projection_markers(space_id).await?;

    // The expand Job runs while the real N-1 writer still owns the Space.
    cli_stdout(&rollout.migrate("--expand").await?)?;
    assert!(
        rollout.v86_objects_present().await?,
        "expand must install the schema 86 per-member MCP OAuth client column while the N-1 writer is live"
    );
    assert!(
        rollout.v87_objects_present().await?,
        "expand must install the schema 87 work progress columns while the N-1 writer is live"
    );
    assert!(old.is_running()?, "expand stopped the live N-1 writer");
    for table in RETIRED_V39_TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(
            present,
            "expand dropped {table} while the live N-1 writer was serving"
        );
    }
    let after = rollout.projection_markers(space_id).await?;
    assert_eq!(after, before, "expand changed live projection markers");
    assert_eq!(
        rollout.meta_min_reader(space_id).await?,
        OLD_BINARY_SCHEMA_VERSION,
        "expand must not retire markers while the N-1 writer is live"
    );
    rollout.open_space(&old, space_id).await?;
    old.stop()?;
    host.stop()?;
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn expand_accepts_an_expanded_oldest_supported_baseline() -> Result<()> {
    let rollout = Rollout::start_with_space_version(OLDEST_SUPPORTED_SPACE_VERSION).await?;
    assert_eq!(
        rollout.versions().await?,
        (
            OLDEST_SUPPORTED_SPACE_VERSION,
            OLDEST_SUPPORTED_SPACE_VERSION,
            rollout.old_host,
            rollout.old_host
        )
    );
    for (_, clean) in V54_TABLE_RENAMES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(clean)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(
            present,
            "fixture removed the N-1 release's clean table {clean} before expand"
        );
    }
    let preserved = Id::new();
    sqlx::query(
        "INSERT INTO space_entities \
         (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
         VALUES ($1, 'user', 'preserved', 1, '{}', 7)",
    )
    .bind(*preserved.as_uuid())
    .execute(&rollout.admin)
    .await?;
    sqlx::query(
        "INSERT INTO space_snapshots \
         (space_id, schema_version, state_format_version, seq, state_blob) \
         VALUES ($1, 37, 1, 7, $2)",
    )
    .bind(*preserved.as_uuid())
    .bind(b"preserved snapshot".as_slice())
    .execute(&rollout.admin)
    .await?;
    sqlx::query(
        "INSERT INTO sessions \
         (space_id, id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES ($1, 'preserved-session', $2, 'acc', 'browser', '', 1, 1)",
    )
    .bind(*preserved.as_uuid())
    .bind([1_u8; 32].as_slice())
    .execute(&rollout.admin)
    .await?;
    // The oldest online fixture carries the schema 77 event-fact
    // columns/run_steers table, the schema 78 command actor column, the schema
    // 79 Workspace archive multipart upload column, the schema 80 space limits
    // column, the schema 81 Task state columns, the schema 82 application
    // policy columns, the schema 83 deferred wakes table, and the schema 84
    // archive columns, but predates the schema 86 MCP OAuth client column and
    // schema 87 work progress columns.
    assert!(
        rollout.baseline_objects_present().await?,
        "the oldest supported baseline must keep every baseline object"
    );
    assert!(
        rollout.old_clean_indexes_present().await?,
        "the oldest supported schema 85 fixture carries every lookup index before expand"
    );
    assert!(
        rollout.v63_objects_present().await?,
        "the oldest supported fixture must have the schema 63 digest_watermarks table before expand"
    );
    assert!(
        rollout.v64_objects_present().await?,
        "the oldest supported fixture must have the schema 64 p2p_peers table before expand"
    );
    assert!(
        rollout.v65_objects_present().await?,
        "the oldest supported schema 70 fixture keeps the bot_template_links table before expand"
    );
    assert!(
        rollout.v66_objects_present().await?,
        "the oldest supported fixture must have the schema 66 web-search columns before expand"
    );
    assert!(
        rollout.v68_objects_present().await?,
        "the oldest supported fixture must have the schema 68 update_policy column before expand"
    );
    assert!(
        rollout.v69_objects_present().await?,
        "the oldest supported fixture already has the schema 69 usage-total objects before expand"
    );
    assert!(
        rollout.v70_objects_present().await?,
        "the oldest supported fixture already has the schema 70 reservation table before expand"
    );
    assert!(
        rollout.v71_objects_present().await?,
        "the oldest supported schema 71 fixture already has the schema 71 conversation columns before expand"
    );
    assert!(
        rollout.v72_objects_present().await?,
        "the oldest supported schema 72 fixture already has the schema 72 message source column before expand"
    );
    assert!(
        rollout.v73_objects_present().await?,
        "the oldest supported schema 73 fixture already has the schema 73 task title and group archived columns before expand"
    );
    assert!(
        rollout.v74_objects_present().await?,
        "the oldest online fixture must have read_watermarks before expand"
    );
    assert!(
        rollout.v75_objects_present().await?,
        "the oldest supported fixture carries the schema 75 background_processes.origin_run_id column before expand"
    );
    assert!(
        rollout.v76_objects_present().await?,
        "the oldest supported fixture carries the schema 76 Memory tombstone projection"
    );
    assert!(
        rollout.v77_objects_present().await?,
        "the oldest supported fixture carries the schema 77 event-fact columns and run_steers table"
    );
    assert!(
        rollout.v78_objects_present().await?,
        "the oldest supported fixture carries the schema 78 command actor column"
    );
    assert!(
        rollout.v79_objects_present().await?,
        "the oldest supported fixture carries the schema 79 Workspace archive multipart upload column"
    );
    assert!(
        rollout.v80_objects_present().await?,
        "the oldest supported fixture carries the schema 80 space limits column"
    );
    assert!(
        rollout.v81_objects_present().await?,
        "the oldest supported fixture carries the schema 81 Task state columns"
    );
    assert!(
        rollout.v82_objects_present().await?,
        "the oldest supported fixture carries the schema 82 application policy columns"
    );
    assert!(
        rollout.v83_objects_present().await?,
        "the oldest supported fixture carries the schema 83 deferred_wakes table"
    );
    assert!(
        rollout.v84_objects_present().await?,
        "the oldest supported fixture carries the schema 84 thread/task archive columns before expand"
    );
    assert!(
        !rollout.v86_objects_present().await?,
        "the oldest supported fixture predates the schema 86 per-member MCP OAuth client column"
    );
    assert!(
        !rollout.v87_objects_present().await?,
        "the oldest supported fixture predates the schema 87 work progress columns"
    );
    // The oldest supported fixture is schema 85, which predates both the
    // schema 86 MCP OAuth client column and the schema 87 work progress
    // columns. The N-1 schema 86 binary and the schema 87 binary both refuse
    // the unexpanded baseline until expand installs their objects.
    let old_before = rollout
        .start_space(&rollout.old_binary, "old-before-baseline-expand")
        .await;
    let old_refusal = match old_before {
        Ok(mut running) => {
            running.stop()?;
            panic!("the N-1 schema 86 binary must not start on an unexpanded schema 85 baseline")
        }
        Err(error) => format!("{error:#}"),
    };
    assert!(old_refusal.contains("schema 63/64"), "{old_refusal}");
    let new_before = rollout
        .start_space(Path::new(BINARY), "new-before-baseline-expand")
        .await;
    let refusal = match new_before {
        Ok(mut running) => {
            running.stop()?;
            panic!("the schema 87 binary must not start on an unexpanded schema 85 baseline")
        }
        Err(error) => format!("{error:#}"),
    };
    assert!(refusal.contains("schema 63/64"), "{refusal}");
    let output = cli_stdout(&rollout.migrate("--expand").await?)?;
    assert!(
        output.contains(&format!(
            "Space schema: {}; minimum reader: {}",
            OLDEST_SUPPORTED_SPACE_VERSION, OLDEST_SUPPORTED_SPACE_VERSION
        )),
        "{output}"
    );
    assert!(
        rollout.baseline_objects_present().await?,
        "the oldest supported baseline must keep every baseline object for the real N-1 binary"
    );
    assert!(
        rollout.v62_objects_present().await?,
        "expand must install the schema 67 lookup indexes on the oldest supported baseline"
    );
    assert!(
        rollout.v63_objects_present().await?,
        "expand must keep the schema 63 digest_watermarks table on the oldest supported baseline"
    );
    assert!(
        rollout.v64_objects_present().await?,
        "expand must keep the schema 64 p2p_peers table on the oldest supported baseline"
    );
    assert!(
        rollout.v65_objects_present().await?,
        "expand must keep the schema 65 bot_template_links table on the oldest supported baseline"
    );
    assert!(
        rollout.v66_objects_present().await?,
        "expand must install the schema 66 web-search columns on the oldest supported baseline"
    );
    assert!(
        rollout.v68_objects_present().await?,
        "expand must keep the schema 68 update_policy column on the oldest supported baseline"
    );
    assert!(
        rollout.v69_objects_present().await?,
        "expand must keep the schema 69 usage-total objects on the oldest supported baseline"
    );
    assert!(
        rollout.v70_objects_present().await?,
        "expand must install the schema 70 reservation table on the oldest supported baseline"
    );
    assert!(
        rollout.v71_objects_present().await?,
        "expand must install the schema 71 conversation columns on the oldest supported baseline"
    );
    assert!(
        rollout.v72_objects_present().await?,
        "expand must install the schema 72 message source column on the oldest supported baseline"
    );
    assert!(
        rollout.v73_objects_present().await?,
        "expand must install the schema 73 task title and group archived columns on the oldest supported baseline"
    );
    assert!(
        rollout.v74_objects_present().await?,
        "expand must install the schema 74 read_watermarks table on the oldest supported baseline"
    );
    assert!(
        rollout.v75_objects_present().await?,
        "expand must install the schema 75 background_processes.origin_run_id column on the oldest supported baseline"
    );
    assert!(rollout.v76_objects_present().await?);
    assert!(
        rollout.v77_objects_present().await?,
        "expand must install the schema 77 event-fact columns and run_steers table on the oldest supported baseline"
    );
    assert!(
        rollout.v78_objects_present().await?,
        "expand must install the schema 78 command actor column on the oldest supported baseline"
    );
    assert!(
        rollout.v79_objects_present().await?,
        "expand must install the schema 79 Workspace archive multipart upload column on the oldest supported baseline"
    );
    assert!(
        rollout.v80_objects_present().await?,
        "expand must install the schema 80 space limits column on the oldest supported baseline"
    );
    assert!(
        rollout.v81_objects_present().await?,
        "expand must install the schema 81 Task state columns on the oldest supported baseline"
    );
    assert!(
        rollout.v82_objects_present().await?,
        "expand must install the schema 82 application policy columns on the oldest supported baseline"
    );
    assert!(
        rollout.v83_objects_present().await?,
        "expand must install the schema 83 deferred_wakes table on the oldest supported baseline"
    );
    assert!(
        rollout.v84_objects_present().await?,
        "expand must install the schema 84 thread/task archive columns on the oldest supported baseline"
    );
    assert!(
        rollout.v86_objects_present().await?,
        "expand must install the schema 86 per-member MCP OAuth client column on the oldest supported baseline"
    );
    assert!(
        rollout.v87_objects_present().await?,
        "expand must install the schema 87 work progress columns on the oldest supported baseline"
    );
    assert_eq!(
        rollout.versions().await?,
        (
            OLDEST_SUPPORTED_SPACE_VERSION,
            OLDEST_SUPPORTED_SPACE_VERSION,
            rollout.old_host,
            rollout.old_host
        ),
        "expand rebased the previous release's expanded database"
    );
    let entity: (String, i64) = sqlx::query_as(
        "SELECT data_json, updated_seq FROM space_entities \
         WHERE space_id = $1 AND kind = 'user' AND entity_id = 'preserved'",
    )
    .bind(*preserved.as_uuid())
    .fetch_one(&rollout.admin)
    .await?;
    assert_eq!(
        entity,
        ("{}".to_owned(), 7),
        "expand changed the oldest-supported baseline data"
    );
    let snapshot: (i64, i32, i64, Vec<u8>) = sqlx::query_as(
        "SELECT schema_version, state_format_version, seq, state_blob \
         FROM space_snapshots WHERE space_id = $1",
    )
    .bind(*preserved.as_uuid())
    .fetch_one(&rollout.admin)
    .await?;
    assert_eq!(
        snapshot,
        (37, 1, 7, b"preserved snapshot".to_vec()),
        "expand changed the existing snapshot"
    );
    let session_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sessions WHERE space_id = $1")
            .bind(*preserved.as_uuid())
            .fetch_one(&rollout.admin)
            .await?;
    assert_eq!(session_count, 1, "expand changed existing sessions");
    for table in RETIRED_V39_TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(present, "expand dropped retired {table} on the baseline");
    }
    let mut old = rollout
        .start_space(&rollout.old_binary, "old-after-baseline-expand")
        .await?;
    assert!(old.is_running()?, "the real N-1 binary could not roll back");
    old.stop()?;
    let mut new = rollout
        .start_space(Path::new(BINARY), "new-after-baseline-expand")
        .await?;
    assert!(
        new.is_running()?,
        "the N binary rejected the expanded baseline"
    );
    new.stop()?;
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn contract_refuses_while_real_n_minus_one_pod_heartbeats() -> Result<()> {
    let rollout = Rollout::start().await?;
    cli_stdout(&rollout.migrate("--expand").await?)?;
    let mut old = rollout
        .start_space(&rollout.old_binary, "old-before-contract")
        .await?;
    let refused = rollout.migrate("--contract").await?;
    assert!(
        !refused.status.success(),
        "contract accepted an active N-1 Pod"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("active N-1 Cluster Pods still heartbeat"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert_eq!(
        rollout.versions().await?,
        (
            OLD_BINARY_SCHEMA_VERSION,
            OLD_BINARY_SCHEMA_VERSION,
            rollout.old_host,
            rollout.old_host
        )
    );
    for table in RETIRED_V39_TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(
            present,
            "refused contract must keep {table} for the live N-1 Pod"
        );
    }

    old.stop()?;
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn new_binary_completes_expand_and_contract_drops_retired_tables_and_blocks_old() -> Result<()>
{
    let rollout = Rollout::start().await?;
    // Also plant `space_snapshots` to prove contract cleans up any lingering
    // v37 transitional snapshot table alongside the 7 retired v39 tables.
    sqlx::raw_sql(CREATE_SPACE_SNAPSHOTS_SQL)
        .execute(&rollout.admin)
        .await?;
    cli_stdout(&rollout.migrate("--expand").await?)?;
    let mut new = rollout
        .start_space(Path::new(BINARY), "new-after-expand")
        .await?;
    assert!(new.is_running()?, "the N binary started after expand");

    let output = cli_stdout(&rollout.migrate("--contract").await?)?;
    assert!(
        output.contains(&format!(
            "Space schema: {SCHEMA_VERSION}; minimum reader: {SCHEMA_VERSION}"
        )),
        "{output}"
    );
    assert!(
        output.contains(&format!(
            "Host schema: {HOST_SCHEMA_VERSION}; minimum reader: {HOST_SCHEMA_VERSION}"
        )),
        "{output}"
    );
    assert!(new.is_running()?, "the N Pod stayed ready across contract");
    assert_eq!(
        rollout.versions().await?,
        (
            SCHEMA_VERSION,
            SCHEMA_VERSION,
            HOST_SCHEMA_VERSION,
            HOST_SCHEMA_VERSION
        )
    );
    assert!(
        rollout.v69_objects_present().await?,
        "contract must keep the schema 69 usage-total objects"
    );
    assert!(
        rollout.v70_objects_present().await?,
        "contract must keep the schema 70 reservation table"
    );
    assert!(
        rollout.v71_objects_present().await?,
        "contract must keep the schema 71 conversation columns"
    );
    assert!(
        rollout.v72_objects_present().await?,
        "contract must keep the schema 72 message source column"
    );
    assert!(
        rollout.v73_objects_present().await?,
        "contract must keep the schema 73 task title and group archived columns"
    );
    assert!(
        rollout.v74_objects_present().await?,
        "contract must keep the schema 74 read_watermarks table"
    );
    assert!(
        rollout.v75_objects_present().await?,
        "contract must keep the schema 75 background_processes.origin_run_id column"
    );
    assert!(rollout.v76_objects_present().await?);
    assert!(
        rollout.v77_objects_present().await?,
        "contract must keep the schema 77 event-fact columns and run_steers table"
    );
    assert!(
        rollout.v78_objects_present().await?,
        "contract must keep the schema 78 command actor column"
    );
    assert!(
        rollout.v79_objects_present().await?,
        "contract must keep the schema 79 Workspace archive multipart upload column"
    );
    assert!(
        rollout.v80_objects_present().await?,
        "contract must keep the schema 80 space limits column"
    );
    assert!(
        rollout.v81_objects_present().await?,
        "contract must keep the schema 81 Task state columns"
    );
    assert!(
        rollout.v82_objects_present().await?,
        "contract must keep the schema 82 application policy columns"
    );
    assert!(
        rollout.v83_objects_present().await?,
        "contract must keep the schema 83 deferred_wakes table"
    );
    assert!(
        rollout.v84_objects_present().await?,
        "contract must keep the schema 84 thread/task archive columns"
    );
    assert!(
        rollout.v86_objects_present().await?,
        "contract must keep the schema 86 per-member MCP OAuth client column"
    );
    assert!(
        rollout.v87_objects_present().await?,
        "contract must keep the schema 87 work progress columns"
    );
    assert!(
        rollout.host_v20_objects_present().await?,
        "contract must keep the Host 20 Account-credit objects"
    );
    assert!(
        rollout.host_v21_objects_present().await?,
        "contract must keep the Host 21 Push Relay objects"
    );
    assert!(
        rollout.host_v22_objects_present().await?,
        "contract must keep the Host 22 catalog_credits_per_usd column"
    );
    assert!(
        rollout.host_v23_objects_present().await?,
        "contract must keep the relay indexes"
    );
    assert!(
        rollout.host_v24_objects_present().await?,
        "contract must keep the Session indexes"
    );
    for table in RETIRED_V39_TABLES
        .into_iter()
        .chain(["space_snapshots", "proj_message_cursors", "space_entities"])
        .chain(V54_TABLE_RENAMES.into_iter().map(|(legacy, _)| legacy))
    {
        let dropped: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NULL")
            .bind(table)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(dropped, "contract must drop {table}");
    }
    for table in V37_TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(present, "contract must preserve canonical {table}");
    }
    let leftover_v54_triggers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_catalog.pg_trigger t \
         JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = current_schema() AND t.tgname LIKE 'neha_v54_%'",
    )
    .fetch_one(&rollout.admin)
    .await?;
    assert_eq!(
        leftover_v54_triggers, 0,
        "contract must drop all v54 triggers"
    );
    let leftover_v54_fns: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_catalog.pg_proc p \
         JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
         WHERE n.nspname = current_schema() AND p.proname LIKE 'neha_v54_%'",
    )
    .fetch_one(&rollout.admin)
    .await?;
    assert_eq!(
        leftover_v54_fns, 0,
        "contract must drop all v54 mirror functions"
    );
    let retired_index_dropped: bool =
        sqlx::query_scalar("SELECT to_regclass('proj_runs_standing_seq') IS NULL")
            .fetch_one(&rollout.admin)
            .await?;
    assert!(
        retired_index_dropped,
        "contract must drop retired proj_runs_standing_seq"
    );
    // Repeat contract must be idempotent.
    cli_stdout(&rollout.migrate("--contract").await?)?;

    // A real N-1 binary started after contract must refuse as too new.
    let old_after = rollout
        .start_space(&rollout.old_binary, "old-after-contract")
        .await;
    assert!(
        old_after.is_err(),
        "real N-1 binary must not start after v39 contract"
    );

    new.stop()?;
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn contract_without_expand_refuses() -> Result<()> {
    // The oldest supported release carries schema 85 and lacks the schema 86
    // per-member MCP OAuth client column and schema 87 work progress columns,
    // so contract must refuse until expand. The N-1 schema 86 fixture is not
    // contract-ready either because schema 87 adds work progress objects; the
    // live N-1 Pod gate still protects that release.
    let rollout = Rollout::start_with_space_version(OLDEST_SUPPORTED_SPACE_VERSION).await?;
    let refused = rollout.migrate("--contract").await?;
    assert!(
        !refused.status.success(),
        "contract accepted an unexpanded schema"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("migrate-schema --expand"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn real_old_binary_opens_a_space_after_expand_and_rollback() -> Result<()> {
    anyhow::ensure!(
        std::env::var_os("NEHA_TEST_S3_ENDPOINT").is_some(),
        "NEHA_TEST_S3_ENDPOINT is required to open a real Space"
    );
    let rollout = Rollout::start().await?;
    let mut host = rollout.start_host("old-host").await?;
    let space_id = rollout.create_space(&host, "old-host").await?;
    let mut old = rollout
        .start_space(&rollout.old_binary, "old-space-before-expand")
        .await?;
    rollout.open_space(&old, space_id).await?;
    assert_eq!(
        rollout.meta_min_reader(space_id).await?,
        OLD_BINARY_SCHEMA_VERSION
    );
    old.stop()?;
    host.stop()?;

    cli_stdout(&rollout.migrate("--expand").await?)?;
    for table in RETIRED_V39_TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&rollout.admin)
            .await?;
        assert!(present, "expand dropped {table} before contract");
    }
    assert_eq!(
        rollout.meta_min_reader(space_id).await?,
        OLD_BINARY_SCHEMA_VERSION
    );
    let mut new = rollout
        .start_space(Path::new(BINARY), "new-space-after-expand")
        .await?;
    rollout.open_space(&new, space_id).await?;
    new.stop()?;
    assert_eq!(
        rollout.meta_min_reader(space_id).await?,
        OLD_BINARY_SCHEMA_VERSION
    );
    let mut reopened = rollout
        .start_space(&rollout.old_binary, "old-space-after-expand")
        .await?;
    rollout.open_space(&reopened, space_id).await?;
    assert_eq!(
        rollout.meta_min_reader(space_id).await?,
        OLD_BINARY_SCHEMA_VERSION
    );
    reopened.stop()?;
    rollout.cleanup().await
}
