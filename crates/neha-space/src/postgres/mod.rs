//! Space startup and configuration wrappers over the PostgreSQL support in
//! `neha-record-sql`.
//!
//! The schema, lease, cluster, pool, and startup primitives live in
//! [`neha_record_sql::postgres`]; this module keeps only the wrappers that
//! depend on the Space's Home and configuration file.

use neha::deployment::DeploymentMode;
use neha::id::Id;
use neha_record_sql::postgres::{Database, PostgresError, startup_database_from_plan};

use crate::config::{Storage, parse_startup_config_with_resources};
use crate::home::Home;

/// Opens and schema-checks the Space database for a standalone Space server.
pub async fn startup_database(
    deployment: DeploymentMode,
    storage: Option<&Storage>,
) -> Result<Database, PostgresError> {
    let resources = parse_startup_config_with_resources(deployment, storage, true)
        .map_err(|error| PostgresError::Config(error.to_string()))?;
    startup_database_from_plan(&resources.database).await
}

/// Validates the Cluster-only storage and key-encryption requirements.
#[cfg(test)]
pub fn validate_cluster_config(storage: Option<&Storage>) -> Result<(), PostgresError> {
    crate::config::validate_cluster_storage(storage)
        .map_err(|error| PostgresError::Config(error.to_string()))
}

/// Returns the persistent Space id for a single-Space PostgreSQL deployment.
pub fn space_id_for_home(home: &Home, supplied: Option<&str>) -> Result<Id, PostgresError> {
    if let Some(supplied) = supplied {
        return supplied.parse().map_err(|error| {
            PostgresError::Config(format!("the hosted Space identity is invalid: {error}"))
        });
    }
    let path = home.root().join("state").join("postgres-space-id");
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            return text.trim().parse().map_err(|error| {
                PostgresError::Config(format!(
                    "the stored PostgreSQL Space identity is invalid: {error}"
                ))
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let id = Id::new();
    std::fs::write(&path, format!("{id}\n"))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind};
    use neha::role::Role;
    use neha::seq::Seq;
    use serde_json::json;

    use crate::identity::Identity;
    use neha_record_sql::postgres::{test_pool, test_pool_shared_space};
    use neha_record_sql::store::postgres::PostgresStore;
    use neha_record_sql::store::{AppendRequest, Store};

    #[test]
    fn cluster_requires_s3_and_a_kek() {
        let error = super::validate_cluster_config(None).unwrap_err();
        assert!(error.to_string().contains("S3"));
        let storage = crate::config::S3Storage {
            bucket: "neha".to_owned(),
            region: "us-east-1".to_owned(),
            endpoint: "http://127.0.0.1:8333".to_owned(),
            prefix: String::new(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        };
        let error =
            super::validate_cluster_config(Some(&crate::config::Storage::S3(storage))).unwrap_err();
        assert!(error.to_string().contains("NEHA_KEK"));
    }

    #[tokio::test]
    async fn postgres_record_round_trip_and_fail_closed_isolation() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL contract: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = Store::open_postgres((*pool).clone(), space).await.unwrap();
        let identity = Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease().expect("the Store holds its lease"),
        )
        .await
        .unwrap();
        let account = identity
            .create_delegated_account("neha-host", "test:owner", "Owner", Role::Owner)
            .await
            .unwrap();
        assert_eq!(account.role, Role::Owner);
        let user = Id::new();
        store
            .append(AppendRequest::new(
                Id::new(),
                "postgres:smoke",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
            ))
            .await
            .unwrap();
        assert_eq!(store.last_seq().await.unwrap(), Seq::from_i64(1).unwrap());

        let unscoped: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&*pool)
            .await
            .unwrap();
        assert_eq!(
            unscoped, 0,
            "forced RLS must fail closed without a Space scope"
        );
        let mut transaction = (*pool).clone().begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(Id::new().to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let wrong_scope: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(wrong_scope, 0, "a wrong Space scope must fail closed");
        transaction.rollback().await.unwrap();
        let mut transaction = (*pool).clone().begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(Id::new().to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        let error = sqlx::query("INSERT INTO events (space_id, seq, kind, class, version, at, author, command, data) VALUES ($1, 2, 'x', 'presentation', 1, 0, '{}', NULL, '{}')")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("42501"),
            "RLS must reject an explicit Space that differs from the GUC"
        );
        transaction.rollback().await.unwrap();
        let mut transaction = (*pool).clone().begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("INSERT INTO events (space_id, seq, kind, class, version, at, author, command, data) VALUES ($1, 2, 'x', 'presentation', 1, 0, '{}', NULL, '{}')")
            .bind(*space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.rollback().await.unwrap();
        assert!(
            sqlx::query("INSERT INTO events (space_id, seq, kind, class, version, at, author, command, data) VALUES (gen_random_uuid(), 1, 'x', 'authority', 1, 0, '{}', NULL, '{}')")
                .execute(&*pool)
                .await
                .is_err()
        );

        store.close().await.unwrap();
        let reopened = Store::open_postgres((*pool).clone(), space).await.unwrap();
        assert_eq!(
            reopened.last_seq().await.unwrap(),
            Seq::from_i64(1).unwrap()
        );
        reopened.close().await.unwrap();
        pool.close().await;
        neha_record_sql::postgres::drop_test_schema(&url, &schema)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn concurrent_first_owner_creates_have_one_winner() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL owner race test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let identity = crate::identity::Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease(),
        )
        .await
        .unwrap();
        let (first, second) = tokio::join!(
            identity.create_delegated_account(
                "neha-host",
                "test:first",
                "First",
                neha::role::Role::Owner
            ),
            identity.create_delegated_account(
                "neha-host",
                "test:second",
                "Second",
                neha::role::Role::Owner
            )
        );
        assert_eq!(first.is_ok() as u8 + second.is_ok() as u8, 1);
        assert!(
            matches!(
                first,
                Err(crate::identity::IdentityError::AlreadyInitialized)
            ) || matches!(
                second,
                Err(crate::identity::IdentityError::AlreadyInitialized)
            ),
            "the losing Owner creation must report AlreadyInitialized"
        );
    }

    #[tokio::test]
    async fn concurrent_pairing_starts_obey_the_source_cap() {
        let Some(url) = neha_record_sql::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL pairing race test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (pool, _schema) = test_pool_shared_space(&url).await.unwrap();
        let space = Id::new();
        let store = PostgresStore::open((*pool).clone(), space).await.unwrap();
        let identity = crate::identity::Identity::open_postgres_fenced(
            (*pool).clone(),
            space,
            store.space_lease(),
        )
        .await
        .unwrap();
        let start = |index: usize| {
            let identity = &identity;
            async move {
                identity
                    .begin_pairing_from(
                        "same-source",
                        "machine",
                        "/workspace",
                        &format!("token-{index}"),
                        &format!("poll-{index}"),
                    )
                    .await
            }
        };
        let (first, second, third) = tokio::join!(start(1), start(2), start(3));
        assert_eq!(
            first.is_ok() as u8 + second.is_ok() as u8 + third.is_ok() as u8,
            2
        );
        assert!(
            [first, second, third].into_iter().any(|result| matches!(
                result,
                Err(crate::identity::IdentityError::TooManyPending)
            ))
        );
    }
}
