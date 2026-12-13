//! Isolated PostgreSQL schema fixture for Standalone integration tests.

use neha::id::Id;
use sqlx::postgres::{PgPool, PgPoolOptions};

/// An isolated PostgreSQL schema and non-superuser runtime role for one test.
///
/// Call [`Self::cleanup`] or [`Self::cleanup_sync`] after stopping the test
/// server. If a test panics before calling cleanup, [`Drop`] drops the schema
/// and role best-effort on a helper thread so local PostgreSQL instances do
/// not accumulate leaked schemas.
pub(crate) struct StandalonePg {
    admin_url: String,
    schema: String,
    pub(crate) role: String,
    pub(crate) owner_url: String,
    pub(crate) runtime_url: String,
    cleaned: bool,
}

impl StandalonePg {
    /// Creates an isolated schema and restricted runtime role, or returns `None`
    /// when `NEHA_TEST_DATABASE_URL` is unset (and not required).
    pub(crate) async fn new() -> Option<Self> {
        let database_url = neha_space::test_support::postgres::test_database_url()?;
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&database_url)
            .await
            .expect("the test PostgreSQL admin pool connects");
        let suffix = Id::new().to_string().replace('-', "");
        let schema = format!("neha_sa_{suffix}");
        let role = format!("neha_sa_{suffix}");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE ROLE {role} LOGIN PASSWORD 'neha_test' \
             NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS"
        )))
        .execute(&admin)
        .await
        .expect("the test PostgreSQL runtime role is created");
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .expect("the test PostgreSQL schema is created");
        admin.close().await;

        let mut owner_url = reqwest::Url::parse(&database_url).expect("a valid PostgreSQL URL");
        owner_url
            .query_pairs_mut()
            .append_pair("options", &format!("-c search_path={schema},public"));
        let mut runtime_url = owner_url.clone();
        runtime_url.set_username(&role).expect("set runtime role");
        runtime_url
            .set_password(Some("neha_test"))
            .expect("set runtime password");

        Some(Self {
            admin_url: database_url,
            schema,
            role,
            owner_url: owner_url.into(),
            runtime_url: runtime_url.into(),
            cleaned: false,
        })
    }

    /// Synchronous wrapper for non-async tests.
    pub(crate) fn new_sync() -> Option<Self> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a test runtime")
            .block_on(Self::new())
    }

    /// Drops the isolated schema and runtime role after the test server stops.
    pub(crate) async fn cleanup(mut self) {
        self.cleaned = true;
        if let Ok(admin) = PgPoolOptions::new()
            .max_connections(1)
            .connect(&self.admin_url)
            .await
        {
            drop_schema_and_role(&admin, &self.schema, &self.role).await;
            admin.close().await;
        }
    }

    /// Synchronous wrapper for [`Self::cleanup`].
    pub(crate) fn cleanup_sync(self) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a test runtime")
            .block_on(self.cleanup());
    }
}

impl Drop for StandalonePg {
    fn drop(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let admin_url = self.admin_url.clone();
        let schema = self.schema.clone();
        let role = self.role.clone();
        let _ = std::thread::spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                runtime.block_on(async move {
                    if let Ok(admin) = PgPoolOptions::new()
                        .max_connections(1)
                        .connect(&admin_url)
                        .await
                    {
                        drop_schema_and_role(&admin, &schema, &role).await;
                        admin.close().await;
                    }
                });
            }
        })
        .join();
    }
}

async fn drop_schema_and_role(admin: &PgPool, schema: &str, role: &str) {
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA IF EXISTS {schema} CASCADE"
    )))
    .execute(admin)
    .await;
    let _ = sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE IF EXISTS {role}")))
        .execute(admin)
        .await;
}
