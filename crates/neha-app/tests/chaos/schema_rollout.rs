use anyhow::{Context as _, Result};
use neha::id::Id;
use neha_space::hosting::HOST_SCHEMA_VERSION;
use neha_space::schema::SCHEMA_VERSION;
use neha_space::test_support::postgres::V37_TABLES;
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

struct Rollout {
    _root: TempDir,
    runtime: PgPool,
    admin: PgPool,
    schema: String,
    runtime_url: String,
    admin_url: String,
    old_binary: PathBuf,
    s3_endpoint: Option<String>,
}

impl Rollout {
    async fn start() -> Result<Self> {
        let base_url = std::env::var("NEHA_TEST_DATABASE_URL")
            .context("NEHA_TEST_DATABASE_URL is required for the schema rollout tests")?;
        let old_binary = std::env::var_os("NEHA_TEST_OLD_BINARY")
            .map(PathBuf::from)
            .context("NEHA_TEST_OLD_BINARY must name the real N-1 binary")?;
        let s3_endpoint = std::env::var("NEHA_TEST_S3_ENDPOINT").ok();
        let root = TempDir::new()?;
        let (runtime, schema) = pg_test::test_pool(&base_url).await?;
        let admin = pg_test::test_admin_pool(&base_url, &schema).await?;
        let runtime_url = database_url(&base_url, &schema, "neha_runtime", "neha_runtime");
        let admin_url = database_url(&base_url, &schema, "", "");

        for table in V37_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP TABLE IF EXISTS {table} CASCADE"
            )))
            .execute(&admin)
            .await?;
        }
        sqlx::query("ALTER TABLE cluster_nodes DROP COLUMN IF EXISTS app_version")
            .execute(&admin)
            .await?;
        sqlx::query("ALTER TABLE neha_schema DROP COLUMN IF EXISTS min_reader_version")
            .execute(&admin)
            .await?;
        sqlx::query("ALTER TABLE host_schema DROP COLUMN IF EXISTS min_reader_version")
            .execute(&admin)
            .await?;
        sqlx::query("UPDATE neha_schema SET version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&admin)
            .await?;
        sqlx::query("UPDATE host_schema SET version = $1")
            .bind(HOST_SCHEMA_VERSION - 1)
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

    async fn snapshot_version(&self, space_id: Id) -> Result<i64> {
        sqlx::query_scalar("SELECT schema_version FROM space_snapshots WHERE space_id = $1")
            .bind(space_id.as_uuid())
            .fetch_one(&self.admin)
            .await
            .map_err(Into::into)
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
    let output = cli_stdout(&rollout.migrate("--expand").await?)?;
    assert!(
        output.contains(&format!(
            "Space schema: {}; minimum reader: {}",
            SCHEMA_VERSION - 1,
            SCHEMA_VERSION - 1
        )),
        "{output}"
    );
    assert_eq!(
        rollout.versions().await?,
        (
            SCHEMA_VERSION - 1,
            SCHEMA_VERSION - 1,
            HOST_SCHEMA_VERSION - 1,
            HOST_SCHEMA_VERSION - 1
        )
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
async fn contract_is_deferred_even_with_active_real_n_minus_one() -> Result<()> {
    let rollout = Rollout::start().await?;
    cli_stdout(&rollout.migrate("--expand").await?)?;
    let mut old = rollout
        .start_space(&rollout.old_binary, "old-before-contract")
        .await?;
    let refused = rollout.migrate("--contract").await?;
    assert!(!refused.status.success(), "v37 contract was accepted");
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("deferred until Phase 1B snapshot retirement"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert_eq!(
        rollout.versions().await?,
        (
            SCHEMA_VERSION - 1,
            SCHEMA_VERSION - 1,
            HOST_SCHEMA_VERSION - 1,
            HOST_SCHEMA_VERSION - 1
        )
    );

    old.stop()?;
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn new_binary_accepts_expand_and_contract_remains_deferred() -> Result<()> {
    let rollout = Rollout::start().await?;
    cli_stdout(&rollout.migrate("--expand").await?)?;
    let mut new = rollout
        .start_space(Path::new(BINARY), "new-after-expand")
        .await?;
    assert!(new.is_running()?, "the N binary started after expand");

    let refused = rollout.migrate("--contract").await?;
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("deferred until Phase 1B snapshot retirement")
    );
    assert!(new.is_running()?, "the N Pod stayed ready");
    assert!(
        rollout.versions().await?
            == (
                SCHEMA_VERSION - 1,
                SCHEMA_VERSION - 1,
                HOST_SCHEMA_VERSION - 1,
                HOST_SCHEMA_VERSION - 1
            ),
        "deferred contract changed a version"
    );
    new.stop()?;
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn contract_without_expand_is_deferred() -> Result<()> {
    let rollout = Rollout::start().await?;
    let refused = rollout.migrate("--contract").await?;
    assert!(
        !refused.status.success(),
        "contract accepted an unexpanded schema"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("deferred until Phase 1B snapshot retirement"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    rollout.cleanup().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "real PostgreSQL N/N-1 rollout; run with just test-chaos"]
async fn real_old_binary_opens_a_space_with_old_snapshot_and_meta_after_expand() -> Result<()> {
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
        rollout.snapshot_version(space_id).await?,
        SCHEMA_VERSION - 1
    );
    assert_eq!(rollout.meta_min_reader(space_id).await?, SCHEMA_VERSION - 1);
    old.stop()?;
    host.stop()?;

    cli_stdout(&rollout.migrate("--expand").await?)?;
    sqlx::query("DELETE FROM space_snapshots WHERE space_id = $1")
        .bind(*space_id.as_uuid())
        .execute(&rollout.admin)
        .await?;
    let mut new = rollout
        .start_space(Path::new(BINARY), "new-space-after-expand")
        .await?;
    rollout.open_space(&new, space_id).await?;
    new.stop()?;
    assert_eq!(
        rollout.snapshot_version(space_id).await?,
        SCHEMA_VERSION - 1,
        "N writes the expanded physical version into its snapshot"
    );
    let mut reopened = rollout
        .start_space(&rollout.old_binary, "old-space-after-expand")
        .await?;
    rollout.open_space(&reopened, space_id).await?;
    assert_eq!(
        rollout.snapshot_version(space_id).await?,
        SCHEMA_VERSION - 1
    );
    assert_eq!(rollout.meta_min_reader(space_id).await?, SCHEMA_VERSION - 1);
    reopened.stop()?;
    rollout.cleanup().await
}
