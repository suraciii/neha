//! Explicit PostgreSQL expand-and-contract schema rollout.

use std::fmt;

use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPoolOptions};
use uuid::Uuid;

use crate::hosting::store::SCHEMA_VERSION as HOST_SCHEMA_VERSION;
use crate::schema::{SCHEMA_VERSION, SchemaError, schema_build_label};

use super::PostgresError;
use super::schema::{enable_space_security, ensure_migrate_reader, grant_runtime_role};

/// The rollout phase to run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchemaMigration {
    /// Add backward-compatible objects and admit the previous build without
    /// advancing the physical baseline version.
    Expand,
    /// Retire the previous build after every old Pod has exited, then advance
    /// the physical baseline version.
    Contract,
}

/// The durable versions and safety checks completed by one migration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SchemaMigrationReport {
    /// The phase that ran.
    pub phase: &'static str,
    /// Space schema version after the transaction.
    pub space_version: i64,
    /// Host schema version after the transaction.
    pub host_version: i64,
    /// Oldest accepted Space build after the transaction.
    pub space_min_reader_version: i64,
    /// Oldest accepted Host build after the transaction.
    pub host_min_reader_version: i64,
    /// Space `meta.min_reader_version` rows aligned with the global gate.
    pub updated_spaces: u64,
    /// Active N-1 nodes that prevented a contract, when any.
    pub old_nodes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ContractState {
    AlreadyContracted,
    Ready,
    TooOld,
    NotExpanded,
}

fn contract_state(
    space_version: i64,
    space_minimum: Option<i64>,
    host_version: i64,
    host_minimum: Option<i64>,
) -> ContractState {
    if space_version < SCHEMA_VERSION - 1 || host_version < HOST_SCHEMA_VERSION - 1 {
        return ContractState::TooOld;
    }
    let at_target = |version, minimum, target| version == target && minimum == Some(target);
    let expanded = |version, minimum, target| version == target - 1 && minimum == Some(target - 1);
    if at_target(space_version, space_minimum, SCHEMA_VERSION)
        && at_target(host_version, host_minimum, HOST_SCHEMA_VERSION)
    {
        ContractState::AlreadyContracted
    } else if (at_target(space_version, space_minimum, SCHEMA_VERSION)
        || expanded(space_version, space_minimum, SCHEMA_VERSION))
        && (at_target(host_version, host_minimum, HOST_SCHEMA_VERSION)
            || expanded(host_version, host_minimum, HOST_SCHEMA_VERSION))
    {
        ContractState::Ready
    } else {
        ContractState::NotExpanded
    }
}

impl fmt::Display for SchemaMigrationReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "PostgreSQL schema {} complete.", self.phase)?;
        writeln!(
            formatter,
            "  Space schema: {}; minimum reader: {}",
            self.space_version, self.space_min_reader_version
        )?;
        writeln!(
            formatter,
            "  Host schema: {}; minimum reader: {}",
            self.host_version, self.host_min_reader_version
        )?;
        write!(
            formatter,
            "  Space version rows aligned: {}",
            self.updated_spaces
        )
    }
}

/// Runs one explicit schema rollout transaction with the owner connection.
pub async fn migrate_schema(
    phase: SchemaMigration,
) -> Result<SchemaMigrationReport, PostgresError> {
    let url = std::env::var("NEHA_PG_INIT_DATABASE_URL")
        .ok()
        .or_else(|| std::env::var("NEHA_DATABASE_URL").ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            PostgresError::Config(
                "migrate-schema requires NEHA_PG_INIT_DATABASE_URL or NEHA_DATABASE_URL".to_owned(),
            )
        })?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await?;
    let initialized: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_name = 'neha_schema') \
         AND EXISTS(SELECT 1 FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_name = 'host_schema')",
    )
    .fetch_one(&pool)
    .await?;
    if !initialized {
        super::schema::initialize(&pool).await?;
    }
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(734_220_002)")
        .execute(&mut *transaction)
        .await?;

    let report = apply(&mut transaction, phase).await?;
    transaction.commit().await?;
    Ok(report)
}

async fn apply(
    connection: &mut PgConnection,
    phase: SchemaMigration,
) -> Result<SchemaMigrationReport, PostgresError> {
    let (space_version, space_min) = read_version(connection, "neha_schema").await?;
    let (host_version, host_min) = read_version(connection, "host_schema").await?;
    if space_version > SCHEMA_VERSION || host_version > HOST_SCHEMA_VERSION {
        return Err(SchemaError::TooNew {
            found: space_version.max(host_version),
            supported: SCHEMA_VERSION.max(HOST_SCHEMA_VERSION),
        }
        .into());
    }

    let (space_minimum, host_minimum, updated_spaces, old_nodes) = match phase {
        SchemaMigration::Expand => {
            if space_version < SCHEMA_VERSION - 1 || host_version < HOST_SCHEMA_VERSION - 1 {
                return Err(PostgresError::Config(format!(
                    "expand supports only Space {}/Host {} or one older; found Space {}/Host {}",
                    SCHEMA_VERSION - 1,
                    HOST_SCHEMA_VERSION - 1,
                    space_version,
                    host_version
                )));
            }
            expand(connection).await?;
            let space_minimum = if space_version < SCHEMA_VERSION {
                SCHEMA_VERSION - 1
            } else {
                space_min.unwrap_or(SCHEMA_VERSION)
            };
            let host_minimum = if host_version < HOST_SCHEMA_VERSION {
                HOST_SCHEMA_VERSION - 1
            } else {
                host_min.unwrap_or(HOST_SCHEMA_VERSION)
            };
            write_minimums(connection, space_minimum, host_minimum).await?;
            let updated_spaces = align_space_meta(connection, space_minimum).await?;
            (space_minimum, host_minimum, updated_spaces, 0)
        }
        SchemaMigration::Contract => {
            match contract_state(space_version, space_min, host_version, host_min) {
                ContractState::TooOld => {
                    return Err(PostgresError::Config(format!(
                        "contract requires Space {}/Host {} or one older; found Space {}/Host {}; run migrate-schema --expand first",
                        SCHEMA_VERSION - 1,
                        HOST_SCHEMA_VERSION - 1,
                        space_version,
                        host_version
                    )));
                }
                ContractState::NotExpanded => {
                    return Err(PostgresError::Config(
                        "contract requires the expanded minimum reader versions; run migrate-schema --expand first"
                            .to_owned(),
                    ));
                }
                ContractState::AlreadyContracted => {
                    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
                    (SCHEMA_VERSION, HOST_SCHEMA_VERSION, updated_spaces, 0)
                }
                ContractState::Ready => {
                    let old_nodes = old_active_nodes(connection).await?;
                    if old_nodes != 0 {
                        return Err(PostgresError::Config(format!(
                            "contract refused: {old_nodes} active N-1 Cluster Pods still heartbeat"
                        )));
                    }
                    write_versions(connection, SCHEMA_VERSION, HOST_SCHEMA_VERSION).await?;
                    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
                    (SCHEMA_VERSION, HOST_SCHEMA_VERSION, updated_spaces, 0)
                }
            }
        }
    };

    Ok(SchemaMigrationReport {
        phase: match phase {
            SchemaMigration::Expand => "expand",
            SchemaMigration::Contract => "contract",
        },
        space_version: if phase == SchemaMigration::Contract {
            SCHEMA_VERSION
        } else {
            space_version
        },
        host_version: if phase == SchemaMigration::Contract {
            HOST_SCHEMA_VERSION
        } else {
            host_version
        },
        space_min_reader_version: space_minimum,
        host_min_reader_version: host_minimum,
        updated_spaces,
        old_nodes,
    })
}

async fn expand(connection: &mut PgConnection) -> Result<(), PostgresError> {
    for statement in [
        "ALTER TABLE cluster_nodes ADD COLUMN IF NOT EXISTS app_version TEXT",
        "CREATE INDEX IF NOT EXISTS cluster_nodes_app_version ON cluster_nodes(app_version)",
        "ALTER TABLE neha_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT",
        "ALTER TABLE host_schema ADD COLUMN IF NOT EXISTS min_reader_version BIGINT",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&mut *connection)
            .await?;
    }
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    grant_runtime_role(connection).await?;
    Ok(())
}

async fn write_versions(
    connection: &mut PgConnection,
    space_minimum: i64,
    host_minimum: i64,
) -> Result<(), PostgresError> {
    sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $2")
        .bind(SCHEMA_VERSION)
        .bind(space_minimum)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $2")
        .bind(HOST_SCHEMA_VERSION)
        .bind(host_minimum)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

async fn write_minimums(
    connection: &mut PgConnection,
    space_minimum: i64,
    host_minimum: i64,
) -> Result<(), PostgresError> {
    sqlx::query("UPDATE neha_schema SET min_reader_version = $1")
        .bind(space_minimum)
        .execute(&mut *connection)
        .await?;
    sqlx::query("UPDATE host_schema SET min_reader_version = $1")
        .bind(host_minimum)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

async fn align_space_meta(
    connection: &mut PgConnection,
    minimum: i64,
) -> Result<u64, PostgresError> {
    let spaces: Vec<String> = sqlx::query_scalar("SELECT id FROM host_spaces ORDER BY id")
        .fetch_all(&mut *connection)
        .await?;
    let mut updated = 0;
    for space in spaces {
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(&space)
            .execute(&mut *connection)
            .await?;
        let result = sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2) \
             ON CONFLICT(space_id, key) DO UPDATE SET value = excluded.value",
        )
        .bind(space.parse::<Uuid>().map_err(|error| {
            PostgresError::Config(format!("host_spaces contains an invalid Space id: {error}"))
        })?)
        .bind(minimum.to_string())
        .execute(&mut *connection)
        .await?;
        updated += result.rows_affected();
    }
    Ok(updated)
}

async fn old_active_nodes(connection: &mut PgConnection) -> Result<u64, PostgresError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cluster_nodes \
         WHERE last_heartbeat >= now() - interval '15 seconds' \
         AND (app_version IS NULL OR app_version <> $1)",
    )
    .bind(schema_build_label())
    .fetch_one(&mut *connection)
    .await?;
    Ok(u64::try_from(count).unwrap_or(0))
}

async fn read_version(
    connection: &mut PgConnection,
    table: &'static str,
) -> Result<(i64, Option<i64>), PostgresError> {
    let version: i64 =
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT version FROM {table}")))
            .fetch_one(&mut *connection)
            .await?;
    let has_minimum: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = $1 \
         AND column_name = 'min_reader_version')",
    )
    .bind(table)
    .fetch_one(&mut *connection)
    .await?;
    let minimum = if has_minimum {
        sqlx::query_scalar::<_, Option<i64>>(sqlx::AssertSqlSafe(format!(
            "SELECT min_reader_version FROM {table}"
        )))
        .fetch_one(&mut *connection)
        .await?
    } else {
        None
    };
    Ok((version, minimum))
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use sqlx::Connection as _;

    use super::{ContractState, SchemaMigration, apply, contract_state, read_version};
    use crate::hosting::store::SCHEMA_VERSION as HOST_SCHEMA_VERSION;
    use crate::postgres::{PostgresError, SPACE_TABLES, test_admin_pool, test_pool};
    use crate::schema::SCHEMA_VERSION;

    #[test]
    fn contract_gate_tracks_space_and_host_independently() {
        let space = SCHEMA_VERSION;
        let host = HOST_SCHEMA_VERSION;
        let cases = [
            (
                "Space-only expanded",
                space - 1,
                Some(space - 1),
                host,
                Some(host),
                ContractState::Ready,
            ),
            (
                "Host-only expanded",
                space,
                Some(space),
                host - 1,
                Some(host - 1),
                ContractState::Ready,
            ),
            (
                "both expanded",
                space - 1,
                Some(space - 1),
                host - 1,
                Some(host - 1),
                ContractState::Ready,
            ),
            (
                "already contracted",
                space,
                Some(space),
                host,
                Some(host),
                ContractState::AlreadyContracted,
            ),
            (
                "current Space with an expanded minimum",
                space,
                Some(space - 1),
                host,
                Some(host),
                ContractState::NotExpanded,
            ),
            (
                "current Host with an expanded minimum",
                space - 1,
                Some(space - 1),
                host,
                Some(host - 1),
                ContractState::NotExpanded,
            ),
            (
                "Space too old",
                space - 2,
                Some(space - 2),
                host,
                Some(host),
                ContractState::TooOld,
            ),
            (
                "Host too old",
                space,
                Some(space),
                host - 2,
                Some(host - 2),
                ContractState::TooOld,
            ),
            (
                "Space minimum missing",
                space - 1,
                None,
                host,
                Some(host),
                ContractState::NotExpanded,
            ),
            (
                "Host minimum missing",
                space - 1,
                Some(space - 1),
                host - 1,
                None,
                ContractState::NotExpanded,
            ),
        ];
        for (name, space_version, space_minimum, host_version, host_minimum, expected) in cases {
            assert_eq!(
                contract_state(space_version, space_minimum, host_version, host_minimum),
                expected,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn postgres_space_only_expand_is_idempotent_and_contracts() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL schema rollout: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        const CHILD_ENV: &str = "NEHA_TEST_SCHEMA_ROLLOUT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            // Process-local environment avoids racing the other PostgreSQL
            // tests while exercising the configured runtime-role grant.
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "postgres_space_only_expand_is_idempotent_and_contracts",
                    "--nocapture",
                ])
                .env(CHILD_ENV, "1")
                .env("NEHA_TEST_DATABASE_URL", &url)
                .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
                .env_remove("NEHA_PG_GATEWAY_ROLE")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "schema rollout child failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        let mut transaction = connection.begin().await.unwrap();

        for table in SPACE_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "REVOKE ALL ON TABLE {table} FROM neha_runtime"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER TABLE {table} DISABLE ROW LEVEL SECURITY"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP POLICY IF EXISTS neha_space_isolation ON {table}"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = NULL")
            .bind(SCHEMA_VERSION - 1)
            .execute(&mut *transaction)
            .await
            .unwrap();

        let first = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        let second = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(first, second, "expand must be idempotent");
        assert_eq!(first.space_version, SCHEMA_VERSION - 1);
        assert_eq!(first.space_min_reader_version, SCHEMA_VERSION - 1);
        assert_eq!(first.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(first.host_min_reader_version, HOST_SCHEMA_VERSION);

        for table in SPACE_TABLES {
            let (enabled, forced): (bool, bool) = sqlx::query_as(
                "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
                 WHERE oid = to_regclass($1)",
            )
            .bind(table)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert!(
                enabled && forced,
                "{table} must have forced RLS after expand"
            );
            let policies: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_policies \
                 WHERE schemaname = current_schema() AND tablename = $1 \
                 AND policyname = 'neha_space_isolation'",
            )
            .bind(table)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert_eq!(policies, 1, "{table} must have one isolation policy");
        }
        transaction.commit().await.unwrap();

        for table in SPACE_TABLES {
            let (select, insert, update, delete): (bool, bool, bool, bool) = sqlx::query_as(
                "SELECT has_table_privilege('neha_runtime', $1, 'SELECT'), \
                 has_table_privilege('neha_runtime', $1, 'INSERT'), \
                 has_table_privilege('neha_runtime', $1, 'UPDATE'), \
                 has_table_privilege('neha_runtime', $1, 'DELETE')",
            )
            .bind(table)
            .fetch_one(&*runtime)
            .await
            .unwrap();
            assert!(
                select && insert && update && delete,
                "expand did not restore runtime privileges on {table}"
            );
            let count: i64 =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                    .fetch_one(&*runtime)
                    .await
                    .unwrap();
            assert_eq!(count, 0, "runtime role saw rows in RLS-scoped {table}");
        }

        let mut transaction = admin.begin().await.unwrap();
        let old_pod = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO cluster_nodes (pod_id, last_heartbeat) VALUES ($1, now())")
            .bind(old_pod)
            .execute(&mut *transaction)
            .await
            .unwrap();
        let error = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            PostgresError::Config(ref message)
                if message.contains("active N-1 Cluster Pods")
        ));
        sqlx::query("DELETE FROM cluster_nodes WHERE pod_id = $1")
            .bind(old_pod)
            .execute(&mut *transaction)
            .await
            .unwrap();

        let contracted = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_eq!(contracted.space_version, SCHEMA_VERSION);
        assert_eq!(contracted.space_min_reader_version, SCHEMA_VERSION);
        assert_eq!(contracted.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(contracted.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert_eq!(
            read_version(&mut transaction, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION))
        );
        assert_eq!(
            read_version(&mut transaction, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        transaction.commit().await.unwrap();
    }
}
