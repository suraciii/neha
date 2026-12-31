//! PostgreSQL HostStore contract fixtures and cases.

use super::*;

struct PostgresFixture;

struct PostgresIsolatedFixture;

fn postgres_skip_reason() -> Option<&'static str> {
    if neha_sql::postgres::test_database_url().is_none() {
        Some("NEHA_TEST_DATABASE_URL is not set")
    } else {
        None
    }
}

async fn open_postgres_contract(isolated: bool) -> ContractStores {
    let url = neha_sql::postgres::test_database_url().unwrap();
    let (pool, schema) = if isolated {
        neha_deployment::test_support::postgres::test_pool_isolated(&url)
            .await
            .unwrap()
    } else {
        neha_deployment::test_support::postgres::test_pool_shared_host(&url)
            .await
            .unwrap()
    };
    let directory = tempdir().unwrap();
    let host = Arc::new(HostStore::open_postgres((*pool).clone()).await.unwrap());
    let cleanup: Cleanup = Box::new(move || -> CleanupFuture {
        Box::pin(async move {
            pool.close().await;
            if isolated {
                neha_record_sql::postgres::drop_test_schema(&url, &schema)
                    .await
                    .unwrap();
            }
        })
    });
    ContractStores {
        _directory: directory,
        host,
        cleanup: Some(cleanup),
    }
}

impl ContractFixture for PostgresFixture {
    fn skip_reason() -> Option<&'static str> {
        postgres_skip_reason()
    }

    async fn open() -> ContractStores {
        open_postgres_contract(false).await
    }
}

impl ContractFixture for PostgresIsolatedFixture {
    fn skip_reason() -> Option<&'static str> {
        postgres_skip_reason()
    }

    async fn open() -> ContractStores {
        open_postgres_contract(true).await
    }
}

// Deployment-global/singleton tests keep an isolated schema so first-Operator
// claims, the deployment config row, and global listings stay deterministic.
contract_test!(
    PostgresIsolatedFixture,
    hosting_enforces_accounts_memberships_quota_and_retention
);
contract_test!(
    PostgresIsolatedFixture,
    host_provider_and_model_default_updates_are_atomic_and_preserve_config
);
contract_test!(
    PostgresIsolatedFixture,
    compute_and_deployment_billing_contract
);
contract_test!(
    PostgresIsolatedFixture,
    operator_claim_invitations_and_email_lifecycle_contract
);
contract_test!(
    PostgresIsolatedFixture,
    spaces_invitations_and_memberships_contract
);
// Row-isolated tests share the deterministic read-only Host schema.
contract_test!(
    PostgresFixture,
    security_passkey_authenticator_and_device_login_contract
);
contract_test!(
    PostgresFixture,
    sessions_handoffs_and_offline_recovery_contract
);
contract_test!(
    PostgresFixture,
    received_direct_invitations_are_recipient_scoped_and_one_use
);
contract_test!(
    PostgresFixture,
    direct_invitations_enforce_active_state_and_per_space_limits
);
contract_test!(
    PostgresFixture,
    received_direct_invitations_filter_member_state_and_token_rows
);
contract_test!(
    PostgresFixture,
    spaces_carry_their_compute_pool_without_leaking_it
);
