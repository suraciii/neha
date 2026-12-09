//! Explicit PostgreSQL expand-and-contract schema rollout.

use std::fmt;

use sqlx::Connection as _;
use sqlx::postgres::{PgConnection, PgPoolOptions};
use uuid::Uuid;

use crate::hosting::store::SCHEMA_VERSION as HOST_SCHEMA_VERSION;
use crate::schema::{SCHEMA_VERSION, SchemaError, schema_build_label};

use super::PostgresError;
use super::schema::{
    OLDEST_SUPPORTED_HOST_VERSION, OLDEST_SUPPORTED_SPACE_VERSION, column_exists,
    enable_space_security, ensure_cluster_schema, ensure_host_schema, ensure_migrate_reader,
    ensure_v37_schema, ensure_v38_schema, grant_runtime_role, host_v11_schema_present,
    host_v12_schema_present, quote_pg_identifier, table_exists, v37_tables_present,
    v38_tables_present,
};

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
    if space_version < OLDEST_SUPPORTED_SPACE_VERSION
        || host_version < OLDEST_SUPPORTED_HOST_VERSION
    {
        return ContractState::TooOld;
    }
    let at_target = |version, minimum, target| version == target && minimum == Some(target);
    let expanded = |version, minimum, oldest, target| {
        version >= oldest && version < target && minimum == Some(version)
    };
    if at_target(space_version, space_minimum, SCHEMA_VERSION)
        && at_target(host_version, host_minimum, HOST_SCHEMA_VERSION)
    {
        ContractState::AlreadyContracted
    } else if (at_target(space_version, space_minimum, SCHEMA_VERSION)
        || expanded(
            space_version,
            space_minimum,
            OLDEST_SUPPORTED_SPACE_VERSION,
            SCHEMA_VERSION,
        ))
        && (at_target(host_version, host_minimum, HOST_SCHEMA_VERSION)
            || expanded(
                host_version,
                host_minimum,
                OLDEST_SUPPORTED_HOST_VERSION,
                HOST_SCHEMA_VERSION,
            ))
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
    let mut connection = pool.acquire().await?;
    let initialized = table_exists(&mut connection, "neha_schema").await?
        && table_exists(&mut connection, "host_schema").await?;
    if !initialized {
        super::schema::initialize_connection(&mut connection).await?;
    }
    let mut transaction = connection.begin().await?;
    // Keep the legacy 1-arg advisory lock on `public` so mixed N/N-1 rollout
    // jobs remain mutually exclusive; scope non-public schemas by name so
    // isolated test schemas run concurrently.
    sqlx::query(
        "DO $$ BEGIN \
           IF current_schema() = 'public' THEN \
             PERFORM pg_advisory_xact_lock(734_220_002); \
           ELSE \
             PERFORM pg_advisory_xact_lock(734_220_002, hashtext(COALESCE(current_schema(), ''))); \
           END IF; \
         END $$",
    )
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
            if space_version < OLDEST_SUPPORTED_SPACE_VERSION
                || host_version < OLDEST_SUPPORTED_HOST_VERSION
            {
                return Err(PostgresError::Config(format!(
                    "expand supports Space {} through {} and Host {} through {}; found Space {}/Host {}",
                    OLDEST_SUPPORTED_SPACE_VERSION,
                    SCHEMA_VERSION,
                    OLDEST_SUPPORTED_HOST_VERSION,
                    HOST_SCHEMA_VERSION,
                    space_version,
                    host_version
                )));
            }
            if host_version == HOST_SCHEMA_VERSION - 2
                && !host_v11_schema_present(connection).await?
            {
                return Err(PostgresError::Config(
                    "the PostgreSQL Host schema 10 baseline has no schema 11 objects; run migrate-schema --expand before startup"
                        .to_owned(),
                ));
            }
            let space_minimum = space_min.ok_or_else(|| {
                PostgresError::Config(
                    "neha_schema has no minimum reader version; expand preserves the existing rollout gate"
                        .to_owned(),
                )
            })?;
            let host_minimum = host_min.ok_or_else(|| {
                PostgresError::Config(
                    "host_schema has no minimum reader version; expand preserves the existing rollout gate"
                        .to_owned(),
                )
            })?;
            expand(connection).await?;
            (space_minimum, host_minimum, 0, 0)
        }
        SchemaMigration::Contract => {
            match contract_state(space_version, space_min, host_version, host_min) {
                ContractState::TooOld => {
                    return Err(PostgresError::Config(format!(
                        "contract requires Space {} through {} and Host {} through {}; found Space {}/Host {}; run migrate-schema --expand first",
                        OLDEST_SUPPORTED_SPACE_VERSION,
                        SCHEMA_VERSION,
                        OLDEST_SUPPORTED_HOST_VERSION,
                        HOST_SCHEMA_VERSION,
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
                    verify_contract_objects_present(connection).await?;
                    drop_retired_snapshot_table(connection).await?;
                    let updated_spaces = align_space_meta(connection, SCHEMA_VERSION).await?;
                    (SCHEMA_VERSION, HOST_SCHEMA_VERSION, updated_spaces, 0)
                }
                ContractState::Ready => {
                    verify_contract_objects_present(connection).await?;
                    let old_nodes = old_active_nodes(connection).await?;
                    if old_nodes != 0 {
                        return Err(PostgresError::Config(format!(
                            "contract refused: {old_nodes} active N-1 Cluster Pods still heartbeat"
                        )));
                    }
                    drop_retired_snapshot_table(connection).await?;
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

pub(crate) async fn expand(connection: &mut PgConnection) -> Result<(), PostgresError> {
    ensure_cluster_schema(connection).await?;
    ensure_host_schema(connection).await?;
    ensure_v37_schema(connection).await?;
    ensure_v38_schema(connection).await?;
    ensure_migrate_reader(connection).await?;
    enable_space_security(connection).await?;
    grant_runtime_role(connection).await?;
    Ok(())
}

async fn verify_contract_objects_present(
    connection: &mut PgConnection,
) -> Result<(), PostgresError> {
    if !v37_tables_present(connection).await?
        || !v38_tables_present(connection).await?
        || !host_v11_schema_present(connection).await?
        || !host_v12_schema_present(connection).await?
    {
        return Err(PostgresError::Config(
            "contract requires schema 37, schema 38, and Host schema 11/12 objects; run migrate-schema --expand first"
                .to_owned(),
        ));
    }
    Ok(())
}

async fn drop_retired_snapshot_table(connection: &mut PgConnection) -> Result<(), PostgresError> {
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(&mut *connection)
        .await?;
    let schema = quote_pg_identifier(&schema);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TABLE IF EXISTS {schema}.space_snapshots"
    )))
    .execute(&mut *connection)
    .await?;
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
    let has_minimum = column_exists(connection, table, "min_reader_version").await?;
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
    use crate::schema::{SCHEMA_VERSION, V37_TABLES, V38_TABLES};
    use crate::store::postgres::purge;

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
                "Space expanded from N-2",
                space - 2,
                Some(space - 2),
                host,
                Some(host),
                ContractState::Ready,
            ),
            (
                "Host expanded from H-2",
                space,
                Some(space),
                host - 2,
                Some(host - 2),
                ContractState::Ready,
            ),
            (
                "Space too old",
                space - 3,
                Some(space - 3),
                host,
                Some(host),
                ContractState::TooOld,
            ),
            (
                "Host too old",
                space,
                Some(space),
                host - 3,
                Some(host - 3),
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
    async fn postgres_expand_refuses_host_nine() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        for statement in [
            "UPDATE host_schema SET version = 9, min_reader_version = 9",
            "ALTER TABLE host_sessions DROP COLUMN passkey_id",
            "ALTER TABLE space_invitations DROP COLUMN label",
            "DROP INDEX host_accounts_username",
            "ALTER TABLE host_accounts DROP CONSTRAINT host_accounts_identifier",
            "ALTER TABLE host_accounts DROP COLUMN username",
            "ALTER TABLE host_accounts ALTER COLUMN email SET NOT NULL",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&admin)
                .await
                .unwrap();
        }
        let refused = crate::postgres::verify_schema_versions(&runtime)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("older than 10"), "{refused}");

        let mut transaction = admin.begin().await.unwrap();
        let refused = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("Host 10 through 12"),
            "{refused}"
        );
        transaction.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v38_expand_preserves_previously_expanded_v36() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL v36 rollout: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        let space = uuid::Uuid::new_v4();

        for table in V38_TABLES {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table} CASCADE")))
                .execute(&admin)
                .await
                .unwrap();
        }
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'preserved', 'Preserved', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS space_snapshots \
             (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, \
              state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL)",
        )
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_snapshots \
             (space_id, schema_version, state_format_version, seq, state_blob) \
             VALUES ($1, 36, 1, 7, $2)",
        )
        .bind(space)
        .bind(b"preserved snapshot".as_slice())
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO space_entities \
             (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ($1, 'user', 'preserved', 1, '{}', 7)",
        )
        .bind(space)
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', '36')",
        )
        .bind(space)
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query("UPDATE neha_schema SET version = 36, min_reader_version = 36")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION)
            .execute(&admin)
            .await
            .unwrap();

        let error = crate::postgres::schema::initialize(&admin)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );
        let error = crate::postgres::verify_schema_versions(&runtime)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("migrate-schema --expand"),
            "{error}"
        );

        let mut transaction = admin.begin().await.unwrap();
        let report = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(report.space_version, 36);
        assert_eq!(report.space_min_reader_version, 36);
        assert_eq!(report.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(report.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert_eq!(report.updated_spaces, 0);
        assert_eq!(
            read_version(&mut transaction, "neha_schema").await.unwrap(),
            (36, Some(36))
        );
        assert_eq!(
            read_version(&mut transaction, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        let preserved_space: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM host_spaces WHERE id = $1 AND address = 'preserved'",
        )
        .bind(space.to_string())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(preserved_space, 1, "expand replaced the existing Space");
        let snapshot: (i64, i32, i64, Vec<u8>) = sqlx::query_as(
            "SELECT schema_version, state_format_version, seq, state_blob \
             FROM space_snapshots WHERE space_id = $1",
        )
        .bind(space)
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(
            snapshot,
            (36, 1, 7, b"preserved snapshot".to_vec()),
            "expand changed the existing snapshot"
        );
        let entity: (String, i64) = sqlx::query_as(
            "SELECT data_json, updated_seq FROM space_entities \
             WHERE space_id = $1 AND kind = 'user' AND entity_id = 'preserved'",
        )
        .bind(space)
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(entity, ("{}".to_owned(), 7));
        let minimum: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(space)
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(minimum, "36", "expand rewrote the Space minimum reader");
        for table in V38_TABLES {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(present, "expand did not create {table}");
        }
        transaction.commit().await.unwrap();

        crate::postgres::schema::initialize(&admin).await.unwrap();
        let mut connection = admin.acquire().await.unwrap();
        assert_eq!(
            read_version(&mut connection, "neha_schema").await.unwrap(),
            (36, Some(36)),
            "startup rebased an expanded v36 database"
        );
        assert_eq!(
            read_version(&mut connection, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        drop(connection);
        crate::postgres::verify_schema_versions(&admin)
            .await
            .unwrap();

        // A current baseline is a version-preserving no-op as well.
        sqlx::query("UPDATE neha_schema SET version = 38, min_reader_version = 38")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE meta SET value = '38' WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(space)
        .execute(&admin)
        .await
        .unwrap();
        let mut transaction = admin.begin().await.unwrap();
        let report = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(report.space_version, SCHEMA_VERSION);
        assert_eq!(report.space_min_reader_version, SCHEMA_VERSION);
        assert_eq!(report.updated_spaces, 0);
        transaction.commit().await.unwrap();
    }

    #[tokio::test]
    async fn postgres_v38_expand_installs_v37_on_unexpanded_v36() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!("skipping PostgreSQL v36 expand: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (_runtime, schema) = test_pool(&url).await.unwrap();
        let admin = test_admin_pool(&url, &schema).await.unwrap();
        for table in V37_TABLES.iter().copied().chain(V38_TABLES) {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table} CASCADE")))
                .execute(&admin)
                .await
                .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = 36, min_reader_version = 36")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET version = $1, min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION)
            .execute(&admin)
            .await
            .unwrap();

        let mut transaction = admin.begin().await.unwrap();
        let report = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(report.space_version, 36);
        assert_eq!(report.space_min_reader_version, 36);
        assert_eq!(report.updated_spaces, 0);
        for table in V37_TABLES.iter().copied().chain(V38_TABLES) {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(present, "expand did not install {table} on v36");
        }
        transaction.commit().await.unwrap();
        crate::postgres::verify_schema_versions(&admin)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn postgres_v38_expand_and_contract_drop_snapshots_and_advance_versions() {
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
                    "postgres_v38_expand_and_contract_drop_snapshots_and_advance_versions",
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

        // Start from a real v37 baseline: none of the additive objects exists,
        // and the transitional `space_snapshots` table is still present.
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS space_snapshots \
             (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, \
              state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL)",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        for table in V37_TABLES
            .iter()
            .copied()
            .chain(V38_TABLES)
            .chain(["space_worker_cleanups"])
        {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP TABLE IF EXISTS {table} CASCADE"
            )))
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        sqlx::query("UPDATE neha_schema SET version = $1, min_reader_version = $1")
            .bind(SCHEMA_VERSION - 1)
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("UPDATE host_schema SET min_reader_version = $1")
            .bind(HOST_SCHEMA_VERSION)
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();

        let refused = crate::postgres::schema::initialize(&admin)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("run migrate-schema --expand"),
            "{refused}"
        );
        assert_eq!(
            read_version(&mut connection, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION - 1, Some(SCHEMA_VERSION - 1))
        );
        let refused = crate::postgres::verify_schema_versions(&runtime)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("run migrate-schema --expand"),
            "{refused}"
        );

        let mut transaction = admin.begin().await.unwrap();
        let unexpanded_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            unexpanded_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{unexpanded_contract}"
        );
        transaction.rollback().await.unwrap();

        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("DROP TABLE IF EXISTS space_worker_cleanups")
            .execute(&mut *transaction)
            .await
            .unwrap();

        let first = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        let cleanup_table: bool =
            sqlx::query_scalar("SELECT to_regclass('space_worker_cleanups') IS NOT NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(
            cleanup_table,
            "expand did not create durable Worker cleanup intents"
        );
        let prefix_index: String = sqlx::query_scalar(
            "SELECT indexdef FROM pg_indexes \
             WHERE schemaname = current_schema() AND indexname = 'space_entities_entity_c'",
        )
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert!(prefix_index.contains("COLLATE \"C\""), "{prefix_index}");
        sqlx::query(
            "CREATE FUNCTION neha_assign_space_id() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN NEW.space_id = neha_current_space_id(); RETURN NEW; END $$",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER neha_assign_space_id BEFORE INSERT ON space_entities \
             FOR EACH ROW EXECUTE FUNCTION neha_assign_space_id()",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER neha_assign_space_id BEFORE INSERT ON space_snapshots \
             FOR EACH ROW EXECUTE FUNCTION neha_assign_space_id()",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        for table in SPACE_TABLES.iter().copied().chain(["space_snapshots"]) {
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
        let second = apply(&mut transaction, SchemaMigration::Expand)
            .await
            .unwrap();
        assert_eq!(first, second, "expand must be idempotent");
        assert_eq!(first.space_version, SCHEMA_VERSION - 1);
        assert_eq!(first.space_min_reader_version, SCHEMA_VERSION - 1);
        assert_eq!(first.host_version, HOST_SCHEMA_VERSION);
        assert_eq!(first.host_min_reader_version, HOST_SCHEMA_VERSION);
        assert_eq!(
            first.updated_spaces, 0,
            "expand must not rewrite Space metadata"
        );

        for table in SPACE_TABLES.iter().copied().chain(["space_snapshots"]) {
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
            let stale_triggers: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_trigger \
                 WHERE tgrelid = to_regclass($1) AND tgname = 'neha_assign_space_id'",
            )
            .bind(table)
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
            assert_eq!(stale_triggers, 0, "{table} kept a stale assignment trigger");
        }
        for table in V37_TABLES.into_iter().chain(V38_TABLES) {
            let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(table)
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
            assert!(present, "expand did not create {table}");
        }
        let pg_fts: bool = sqlx::query_scalar("SELECT to_regclass('proj_messages_fts') IS NULL")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert!(pg_fts, "PostgreSQL must not create the SQLite FTS table");
        let assignment_function: bool =
            sqlx::query_scalar("SELECT to_regprocedure('neha_assign_space_id()') IS NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(
            assignment_function,
            "expand kept the stale assignment function"
        );
        transaction.commit().await.unwrap();

        for table in SPACE_TABLES.iter().copied().chain(["space_snapshots"]) {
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

        // Verify pre-contract cold-Space purge clears legacy `space_snapshots` rows.
        let pre_contract_purged = neha::id::Id::new();
        {
            let mut tx = admin.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(pre_contract_purged.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO space_snapshots \
                 (space_id, schema_version, state_format_version, seq, state_blob) \
                 VALUES ($1, 37, 6, 1, $2)",
            )
            .bind(*pre_contract_purged.as_uuid())
            .bind(b"legacy".as_slice())
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        purge(&admin, pre_contract_purged).await.unwrap();
        let remaining_legacy: i64 = {
            let mut tx = admin.begin().await.unwrap();
            sqlx::query("SELECT set_config('neha.space_id', $1, true)")
                .bind(pre_contract_purged.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            let count =
                sqlx::query_scalar("SELECT COUNT(*) FROM space_snapshots WHERE space_id = $1")
                    .bind(*pre_contract_purged.as_uuid())
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            tx.commit().await.unwrap();
            count
        };
        assert_eq!(
            remaining_legacy, 0,
            "pre-contract purge must delete legacy space_snapshots rows"
        );

        let space = neha::id::Id::new();
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO host_spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES ($1, 'contracted', 'Contracted', 'owner', 'active', 0)",
        )
        .bind(space.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO meta (space_id, key, value) VALUES ($1, 'min_reader_version', $2)",
        )
        .bind(*space.as_uuid())
        .bind((SCHEMA_VERSION - 1).to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
        // An active N-1 pod blocks contract and leaves versions and `space_snapshots` intact.
        let old_pod = uuid::Uuid::new_v4();
        sqlx::query(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining, app_version) \
             VALUES ($1, '10.0.0.2:8080', now(), false, '0.0.0-old')",
        )
        .bind(old_pod)
        .execute(&mut *transaction)
        .await
        .unwrap();
        let blocked = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(matches!(
            blocked,
            PostgresError::Config(ref message)
                if message.contains("active N-1 Cluster Pods still heartbeat")
        ));
        assert_eq!(
            read_version(&mut transaction, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION - 1, Some(SCHEMA_VERSION - 1))
        );
        let snapshots_still_present: bool =
            sqlx::query_scalar("SELECT to_regclass('space_snapshots') IS NOT NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(
            snapshots_still_present,
            "refused contract must keep space_snapshots"
        );

        // Once N-1 pods drain and expire, contract drops `space_snapshots`,
        // advances versions, aligns per-Space meta, and is idempotent.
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
        assert_eq!(contracted.updated_spaces, 1);
        assert_eq!(
            read_version(&mut transaction, "neha_schema").await.unwrap(),
            (SCHEMA_VERSION, Some(SCHEMA_VERSION))
        );
        assert_eq!(
            read_version(&mut transaction, "host_schema").await.unwrap(),
            (HOST_SCHEMA_VERSION, Some(HOST_SCHEMA_VERSION))
        );
        let snapshots_dropped: bool =
            sqlx::query_scalar("SELECT to_regclass('space_snapshots') IS NULL")
                .fetch_one(&mut *transaction)
                .await
                .unwrap();
        assert!(snapshots_dropped, "contract must drop space_snapshots");
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let aligned: String = sqlx::query_scalar(
            "SELECT value FROM meta WHERE space_id = $1 AND key = 'min_reader_version'",
        )
        .bind(*space.as_uuid())
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
        assert_eq!(aligned, SCHEMA_VERSION.to_string());
        let repeated = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_eq!(repeated, contracted, "contract must be idempotent");

        // On an already-contracted 38/38 + 12/12 database:
        // 1) A lingering `space_snapshots` table is dropped idempotently.
        sqlx::query(
            "CREATE TABLE space_snapshots \
             (space_id UUID PRIMARY KEY, schema_version BIGINT NOT NULL, \
              state_format_version INTEGER NOT NULL, seq BIGINT NOT NULL, state_blob BYTEA NOT NULL)",
        )
        .execute(&mut *transaction)
        .await
        .unwrap();
        let cleaned = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap();
        assert_eq!(cleaned, contracted);
        let lingering_dropped: bool = !super::table_exists(&mut transaction, "space_snapshots")
            .await
            .unwrap();
        assert!(
            lingering_dropped,
            "already-contracted --contract must drop a lingering space_snapshots table"
        );
        // 2) Missing required objects are refused even at 38/38 + 12/12.
        sqlx::query("SAVEPOINT missing_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DROP TABLE proj_file_scopes")
            .execute(&mut *transaction)
            .await
            .unwrap();
        let incomplete_contract = apply(&mut transaction, SchemaMigration::Contract)
            .await
            .unwrap_err();
        assert!(
            incomplete_contract
                .to_string()
                .contains("migrate-schema --expand"),
            "{incomplete_contract}"
        );
        sqlx::query("ROLLBACK TO SAVEPOINT missing_object_check")
            .execute(&mut *transaction)
            .await
            .unwrap();

        // Put one synthetic row in every new table so purge proves that the
        // shared catalog, not only the legacy tables, is fully cleared.
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        for table in V37_TABLES.into_iter().chain(V38_TABLES) {
            let columns: Vec<(String, String)> = sqlx::query_as(
                "SELECT column_name, data_type FROM information_schema.columns \
                 WHERE table_schema = current_schema() AND table_name = $1 \
                 AND column_name <> 'space_id' ORDER BY ordinal_position",
            )
            .bind(table)
            .fetch_all(&mut *transaction)
            .await
            .unwrap();
            let names = columns
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let values = columns
                .iter()
                .map(|(_, data_type)| match data_type.as_str() {
                    "text" => "'x'",
                    "bigint" | "integer" => "1",
                    "bytea" => "'\\x00'",
                    other => panic!("unsupported rollout migration type {other}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO {table} (space_id, {names}) VALUES ($1, {values})"
            )))
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        transaction.commit().await.unwrap();

        let wrong_space = neha::id::Id::new();
        let mut transaction = runtime.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(wrong_space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let visible: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_entities")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(
            visible, 0,
            "a wrong Space scope saw another Space's entities"
        );
        let refused = sqlx::query(
            "INSERT INTO space_entities (space_id, kind, entity_id, dto_version, data_json, updated_seq) \
             VALUES ($1, 'user', 'wrong-scope', 1, '{}', 1)",
        )
        .bind(*space.as_uuid())
        .execute(&mut *transaction)
        .await
        .unwrap_err();
        assert_eq!(
            refused.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "RLS must reject a row for a different Space"
        );
        transaction.rollback().await.unwrap();

        purge(&admin, space).await.unwrap();
        for table in V37_TABLES.into_iter().chain(V38_TABLES) {
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
            )))
            .bind(*space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
            assert_eq!(count, 0, "purge left rows in {table}");
        }
        let tombstone: (i64, bool) =
            sqlx::query_as("SELECT fencing_token, draining FROM space_leases WHERE space_id = $1")
                .bind(*space.as_uuid())
                .fetch_one(&admin)
                .await
                .unwrap();
        assert_eq!(tombstone, (1, true), "purge keeps the fencing tombstone");
    }
}
