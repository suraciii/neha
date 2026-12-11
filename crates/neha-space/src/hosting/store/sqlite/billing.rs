//! SQLite storage for Control Plane Deployment Providers, Models, Space Credits,
//! anti-abuse one-time initial grants, and Deployment usage debits.

use neha::id::Id;
use neha::time::Timestamp;
use sqlx::Row as _;
use sqlx::SqliteConnection;

use super::{HostError, SqliteHostStore};
use crate::hosting::seam::{ComputeUsageDebit, UsageDebit as DeploymentUsageDebit};
use crate::hosting::store::{
    HostComputeUsageRow, HostDefaultModelUpdate, HostDeploymentConfig,
    HostDeploymentConfigExt as _, HostDeploymentUsageRow, HostModelRecord, HostProviderRecord,
    HostSpaceCreditGrant, HostSpaceCreditRecord,
};

/// Idempotently creates the Deployment billing tables on a fresh or existing v12 SQLite Host DB.
pub(super) async fn ensure_deployment_billing_schema(
    connection: &mut SqliteConnection,
) -> Result<(), HostError> {
    for statement in [
        "CREATE TABLE IF NOT EXISTS host_deployment_config (\
            config_key TEXT PRIMARY KEY, \
            managed_models_paused INTEGER NOT NULL DEFAULT 0, \
            hosted_compute_rate_micro_usd_per_hour INTEGER NOT NULL DEFAULT 0, \
            hosted_compute_rate_configured INTEGER NOT NULL DEFAULT 0, \
            hosted_compute_paused INTEGER NOT NULL DEFAULT 0, \
            default_initial_credit_micro_usd INTEGER NOT NULL DEFAULT 0, \
            default_model_id TEXT, \
            registration_mode TEXT, \
            default_space_quota INTEGER, \
            updated_at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS host_providers (\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, protocol TEXT NOT NULL, \
            base_url TEXT NOT NULL, vendor TEXT, sealed_api_key BLOB NOT NULL, \
            enabled INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL, \
            updated_at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS host_models (\
            id TEXT PRIMARY KEY, provider_id TEXT NOT NULL, name TEXT NOT NULL, \
            display_name TEXT, context_limit INTEGER NOT NULL, max_output INTEGER NOT NULL, \
            reads_images INTEGER NOT NULL, tools INTEGER NOT NULL, thinking_json TEXT, \
            pricing_json TEXT, published INTEGER NOT NULL DEFAULT 0, \
            created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL)",
        "CREATE UNIQUE INDEX IF NOT EXISTS host_models_provider_name \
         ON host_models(provider_id, name)",
        "CREATE TABLE IF NOT EXISTS host_space_credits (\
            space_id TEXT PRIMARY KEY, granted_micro_usd INTEGER NOT NULL DEFAULT 0, \
            spent_micro_usd INTEGER NOT NULL DEFAULT 0, \
            compute_spent_micro_usd INTEGER NOT NULL DEFAULT 0, \
            suspended INTEGER NOT NULL DEFAULT 0, \
            updated_at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS host_account_initial_credits (\
            account_id TEXT PRIMARY KEY, first_space_id TEXT NOT NULL, \
            granted_micro_usd INTEGER NOT NULL, granted_at INTEGER NOT NULL)",
        "CREATE TABLE IF NOT EXISTS host_space_credit_grants (\
            id TEXT PRIMARY KEY, space_id TEXT NOT NULL, kind TEXT NOT NULL, \
            amount_micro_usd INTEGER NOT NULL, note TEXT, created_by TEXT, \
            created_at INTEGER NOT NULL)",
        "CREATE INDEX IF NOT EXISTS host_space_credit_grants_space \
         ON host_space_credit_grants(space_id, created_at DESC)",
        "CREATE TABLE IF NOT EXISTS host_deployment_usage (\
            id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
            space_id TEXT NOT NULL, provider_id TEXT NOT NULL, model_id TEXT, \
            model_name TEXT NOT NULL, uncached_input INTEGER NOT NULL, \
            cache_read INTEGER NOT NULL, cache_write INTEGER NOT NULL, \
            output INTEGER NOT NULL, reasoning INTEGER NOT NULL, \
            cost_micro_usd INTEGER NOT NULL, cache_savings_micro_usd INTEGER NOT NULL, \
            created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS host_deployment_usage_space_created \
         ON host_deployment_usage(space_id, created_at DESC)",
        "CREATE INDEX IF NOT EXISTS host_deployment_usage_created \
         ON host_deployment_usage(created_at DESC)",
        "CREATE TABLE IF NOT EXISTS host_deployment_compute_usage (\
            id TEXT PRIMARY KEY, idempotency_key TEXT NOT NULL UNIQUE, \
            space_id TEXT NOT NULL, computer_id TEXT NOT NULL, session_id TEXT NOT NULL, \
            slice_index INTEGER NOT NULL, duration_seconds INTEGER NOT NULL, \
            rate_micro_usd_per_hour INTEGER NOT NULL, cost_micro_usd INTEGER NOT NULL, \
            created_at INTEGER NOT NULL, month_key TEXT NOT NULL, day_key TEXT NOT NULL)",
        "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_space_created \
         ON host_deployment_compute_usage(space_id, created_at DESC)",
        "CREATE INDEX IF NOT EXISTS host_deployment_compute_usage_created \
         ON host_deployment_compute_usage(created_at DESC)",
    ] {
        sqlx::query(statement).execute(&mut *connection).await?;
    }
    let config_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('host_deployment_config')")
            .fetch_all(&mut *connection)
            .await?;
    if !config_columns.iter().any(|col| col == "registration_mode") {
        sqlx::query("ALTER TABLE host_deployment_config ADD COLUMN registration_mode TEXT")
            .execute(&mut *connection)
            .await?;
    }
    if !config_columns
        .iter()
        .any(|col| col == "default_space_quota")
    {
        sqlx::query("ALTER TABLE host_deployment_config ADD COLUMN default_space_quota INTEGER")
            .execute(&mut *connection)
            .await?;
    }
    let rate_present_before = config_columns
        .iter()
        .any(|col| col == "hosted_compute_rate_micro_usd_per_hour");
    if !rate_present_before {
        sqlx::query(
            "ALTER TABLE host_deployment_config \
             ADD COLUMN hosted_compute_rate_micro_usd_per_hour INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&mut *connection)
        .await?;
    }
    if !config_columns
        .iter()
        .any(|col| col == "hosted_compute_paused")
    {
        sqlx::query(
            "ALTER TABLE host_deployment_config \
             ADD COLUMN hosted_compute_paused INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&mut *connection)
        .await?;
    }
    let rate_marker_missing = !config_columns
        .iter()
        .any(|col| col == "hosted_compute_rate_configured");
    if rate_marker_missing {
        sqlx::query(
            "ALTER TABLE host_deployment_config \
             ADD COLUMN hosted_compute_rate_configured INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&mut *connection)
        .await?;
        // A pre-#731 row had no rate column at all: adding the column's
        // default 0 is not an Operator choice, so the environment may supply
        // the initial rate. A #731 row did have the column, so every value it
        // stores (including an explicit 0) is authoritative.
        if rate_present_before {
            sqlx::query("UPDATE host_deployment_config SET hosted_compute_rate_configured = 1")
                .execute(&mut *connection)
                .await?;
        }
    }
    let credit_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('host_space_credits')")
            .fetch_all(&mut *connection)
            .await?;
    if !credit_columns
        .iter()
        .any(|col| col == "compute_spent_micro_usd")
    {
        sqlx::query(
            "ALTER TABLE host_space_credits \
             ADD COLUMN compute_spent_micro_usd INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&mut *connection)
        .await?;
    }
    let invite_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
            .fetch_all(&mut *connection)
            .await?;
    if !invite_columns.iter().any(|col| col == "max_uses") {
        sqlx::query("ALTER TABLE space_invitations ADD COLUMN max_uses INTEGER NOT NULL DEFAULT 1")
            .execute(&mut *connection)
            .await?;
    }
    if !invite_columns.iter().any(|col| col == "use_count") {
        sqlx::query(
            "ALTER TABLE space_invitations ADD COLUMN use_count INTEGER NOT NULL DEFAULT 0",
        )
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

use crate::hosting::store::host_rows::{
    ensure_grant_capacity, parse_id_col, positive_micro_usd,
    sqlite::{
        compute_usage_from_row, credit_from_row, deployment_config_from_row, grant_from_row,
        model_from_row, provider_from_row, usage_from_row,
    },
};

impl SqliteHostStore {
    pub async fn deployment_config(&self) -> Result<HostDeploymentConfig, HostError> {
        let row = sqlx::query(
            "SELECT managed_models_paused, default_initial_credit_micro_usd, \
                    default_model_id, registration_mode, default_space_quota, updated_at, \
                    hosted_compute_rate_micro_usd_per_hour, hosted_compute_rate_configured, \
                    hosted_compute_paused \
             FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(HostDeploymentConfig::default().with_environment_rate_default());
        };
        Ok(deployment_config_from_row(&row)?.with_environment_rate_default())
    }

    pub async fn set_deployment_config(
        &self,
        config: &HostDeploymentConfig,
    ) -> Result<(), HostError> {
        // An unconfigured rate is an environment default merged in on read;
        // persisting it here would freeze that default as an Operator choice.
        let config = config.clone().normalized_for_persistence();
        sqlx::query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, default_initial_credit_micro_usd, \
              default_model_id, registration_mode, default_space_quota, updated_at, \
              hosted_compute_rate_micro_usd_per_hour, hosted_compute_rate_configured, \
              hosted_compute_paused) \
             VALUES ('default', ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(config_key) DO UPDATE SET \
                managed_models_paused = excluded.managed_models_paused, \
                default_initial_credit_micro_usd = excluded.default_initial_credit_micro_usd, \
                default_model_id = excluded.default_model_id, \
                registration_mode = excluded.registration_mode, \
                default_space_quota = excluded.default_space_quota, \
                updated_at = excluded.updated_at, \
                hosted_compute_rate_micro_usd_per_hour = \
                    excluded.hosted_compute_rate_micro_usd_per_hour, \
                hosted_compute_rate_configured = excluded.hosted_compute_rate_configured, \
                hosted_compute_paused = excluded.hosted_compute_paused",
        )
        .bind(i64::from(config.managed_models_paused))
        .bind(i64::try_from(config.default_initial_credit_micro_usd).unwrap_or(i64::MAX))
        .bind(config.default_model_id.map(|id| id.to_string()))
        .bind(config.registration_mode.map(|mode| mode.as_str()))
        .bind(config.default_space_quota.map(i64::from))
        .bind(config.updated_at)
        .bind(i64::try_from(config.hosted_compute_rate_micro_usd_per_hour).unwrap_or(i64::MAX))
        .bind(i64::from(config.hosted_compute_rate_configured))
        .bind(i64::from(config.hosted_compute_paused))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_host_providers(&self) -> Result<Vec<HostProviderRecord>, HostError> {
        let rows = sqlx::query(
            "SELECT id, name, protocol, base_url, vendor, sealed_api_key, enabled, \
                    created_at, updated_at \
             FROM host_providers ORDER BY created_at ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(provider_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn host_provider(&self, id: Id) -> Result<Option<HostProviderRecord>, HostError> {
        let row = sqlx::query(
            "SELECT id, name, protocol, base_url, vendor, sealed_api_key, enabled, \
                    created_at, updated_at \
             FROM host_providers WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref()
            .map(provider_from_row)
            .transpose()
            .map_err(Into::into)
    }

    pub async fn insert_host_provider_with_models(
        &self,
        provider: &HostProviderRecord,
        models: &[HostModelRecord],
        adopt_default_model: Option<Id>,
    ) -> Result<Option<Id>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        sqlx::query(
            "INSERT INTO host_providers \
             (id, name, protocol, base_url, vendor, sealed_api_key, enabled, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(provider.id.to_string())
        .bind(&provider.name)
        .bind(&provider.protocol)
        .bind(&provider.base_url)
        .bind(&provider.vendor)
        .bind(&provider.sealed_api_key)
        .bind(i64::from(provider.enabled))
        .bind(provider.created_at)
        .bind(provider.updated_at)
        .execute(&mut *transaction)
        .await?;
        for model in models {
            let thinking_json = model
                .thinking
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|e| HostError::Invalid(e.to_string()))?;
            let pricing_json = model
                .pricing
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|e| HostError::Invalid(e.to_string()))?;
            sqlx::query(
                "INSERT INTO host_models \
                 (id, provider_id, name, display_name, context_limit, max_output, \
                  reads_images, tools, thinking_json, pricing_json, published, \
                  created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(model.id.to_string())
            .bind(model.provider_id.to_string())
            .bind(&model.name)
            .bind(&model.display_name)
            .bind(i64::from(model.context_limit))
            .bind(i64::from(model.max_output))
            .bind(i64::from(model.reads_images))
            .bind(i64::from(model.tools))
            .bind(thinking_json)
            .bind(pricing_json)
            .bind(i64::from(model.published))
            .bind(model.created_at)
            .bind(model.updated_at)
            .execute(&mut *transaction)
            .await?;
        }
        if let Some(candidate) = adopt_default_model {
            sqlx::query(
                "INSERT INTO host_deployment_config \
                 (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                  default_model_id, updated_at) \
                 VALUES ('default', 0, 0, ?, ?) \
                 ON CONFLICT(config_key) DO UPDATE SET \
                    default_model_id = COALESCE(host_deployment_config.default_model_id, excluded.default_model_id), \
                    updated_at = CASE \
                        WHEN host_deployment_config.default_model_id IS NULL THEN excluded.updated_at \
                        ELSE host_deployment_config.updated_at \
                    END",
            )
            .bind(candidate.to_string())
            .bind(provider.updated_at)
            .execute(&mut *transaction)
            .await?;
        }
        let default_model_id: Option<Option<String>> = sqlx::query_scalar(
            "SELECT default_model_id FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let default_model_id = default_model_id.flatten().map(parse_id_col).transpose()?;
        transaction.commit().await?;
        Ok(default_model_id)
    }

    pub async fn delete_host_provider(&self, id: Id) -> Result<bool, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let provider_str = id.to_string();
        sqlx::query(
            "UPDATE host_deployment_config SET default_model_id = NULL \
             WHERE config_key = 'default' AND default_model_id IN \
               (SELECT id FROM host_models WHERE provider_id = ?)",
        )
        .bind(&provider_str)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM host_models WHERE provider_id = ?")
            .bind(&provider_str)
            .execute(&mut *transaction)
            .await?;
        let deleted = sqlx::query("DELETE FROM host_providers WHERE id = ?")
            .bind(&provider_str)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(deleted.rows_affected() > 0)
    }

    pub async fn list_host_models(
        &self,
        provider_id: Option<Id>,
    ) -> Result<Vec<HostModelRecord>, HostError> {
        let rows = if let Some(provider_id) = provider_id {
            sqlx::query(
                "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                        reads_images, tools, thinking_json, pricing_json, published, \
                        created_at, updated_at \
                 FROM host_models WHERE provider_id = ? ORDER BY name ASC, id ASC",
            )
            .bind(provider_id.to_string())
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                        reads_images, tools, thinking_json, pricing_json, published, \
                        created_at, updated_at \
                 FROM host_models ORDER BY provider_id ASC, name ASC, id ASC",
            )
            .fetch_all(&self.pool)
            .await?
        };
        rows.iter()
            .map(model_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn host_model(&self, id: Id) -> Result<Option<HostModelRecord>, HostError> {
        let row = sqlx::query(
            "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                    reads_images, tools, thinking_json, pricing_json, published, \
                    created_at, updated_at \
             FROM host_models WHERE id = ?",
        )
        .bind(id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref()
            .map(model_from_row)
            .transpose()
            .map_err(Into::into)
    }

    pub async fn update_host_model(
        &self,
        model: &HostModelRecord,
        default_update: HostDefaultModelUpdate,
    ) -> Result<bool, HostError> {
        let thinking_json = model
            .thinking
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| HostError::Invalid(e.to_string()))?;
        let pricing_json = model
            .pricing
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| HostError::Invalid(e.to_string()))?;
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let updated = sqlx::query(
            "UPDATE host_models SET \
                display_name = ?, context_limit = ?, max_output = ?, \
                reads_images = ?, tools = ?, thinking_json = ?, pricing_json = ?, \
                published = ?, updated_at = ? \
             WHERE id = ?",
        )
        .bind(&model.display_name)
        .bind(i64::from(model.context_limit))
        .bind(i64::from(model.max_output))
        .bind(i64::from(model.reads_images))
        .bind(i64::from(model.tools))
        .bind(thinking_json)
        .bind(pricing_json)
        .bind(i64::from(model.published))
        .bind(model.updated_at)
        .bind(model.id.to_string())
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() > 0 {
            match default_update {
                HostDefaultModelUpdate::Keep => {}
                HostDefaultModelUpdate::Set(id) => {
                    sqlx::query(
                        "INSERT INTO host_deployment_config \
                         (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                          default_model_id, updated_at) \
                         VALUES ('default', 0, 0, ?, ?) \
                         ON CONFLICT(config_key) DO UPDATE SET \
                            default_model_id = excluded.default_model_id, \
                            updated_at = excluded.updated_at",
                    )
                    .bind(id.to_string())
                    .bind(model.updated_at)
                    .execute(&mut *transaction)
                    .await?;
                }
                HostDefaultModelUpdate::ClearIf(id) => {
                    sqlx::query(
                        "UPDATE host_deployment_config \
                         SET default_model_id = NULL, updated_at = ? \
                         WHERE config_key = 'default' AND default_model_id = ?",
                    )
                    .bind(model.updated_at)
                    .bind(id.to_string())
                    .execute(&mut *transaction)
                    .await?;
                }
            }
        }
        transaction.commit().await?;
        Ok(updated.rows_affected() > 0)
    }

    pub async fn space_credit(
        &self,
        space_id: Id,
    ) -> Result<Option<HostSpaceCreditRecord>, HostError> {
        let row = sqlx::query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = ?",
        )
        .bind(space_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref()
            .map(credit_from_row)
            .transpose()
            .map_err(Into::into)
    }

    pub async fn list_space_credits(&self) -> Result<Vec<HostSpaceCreditRecord>, HostError> {
        let rows = sqlx::query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits ORDER BY updated_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(credit_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn list_space_credit_grants(
        &self,
        space_id: Id,
    ) -> Result<Vec<HostSpaceCreditGrant>, HostError> {
        let rows = sqlx::query(
            "SELECT id, space_id, kind, amount_micro_usd, note, created_by, created_at \
             FROM host_space_credit_grants WHERE space_id = ? \
             ORDER BY created_at DESC, id DESC",
        )
        .bind(space_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(grant_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn grant_space_credit(
        &self,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
        created_by: Id,
    ) -> Result<HostSpaceCreditRecord, HostError> {
        let amount_i64 = positive_micro_usd(amount_micro_usd, "grant")?;
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let space_str = space_id.to_string();
        let current_granted: Option<i64> = sqlx::query_scalar(
            "SELECT granted_micro_usd FROM host_space_credits WHERE space_id = ?",
        )
        .bind(&space_str)
        .fetch_optional(&mut *transaction)
        .await?;
        ensure_grant_capacity(current_granted, amount_i64)?;
        sqlx::query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES (?, ?, 0, 0, ?) \
             ON CONFLICT(space_id) DO UPDATE SET \
                granted_micro_usd = granted_micro_usd + excluded.granted_micro_usd, \
                updated_at = excluded.updated_at",
        )
        .bind(&space_str)
        .bind(amount_i64)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO host_space_credit_grants \
             (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES (?, ?, 'grant', ?, ?, ?, ?)",
        )
        .bind(Id::new().to_string())
        .bind(&space_str)
        .bind(amount_i64)
        .bind(note)
        .bind(created_by.to_string())
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        let row = sqlx::query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = ?",
        )
        .bind(&space_str)
        .fetch_one(&mut *transaction)
        .await?;
        let record = credit_from_row(&row)?;
        transaction.commit().await?;
        Ok(record)
    }

    pub async fn revoke_space_credit(
        &self,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
        created_by: Id,
    ) -> Result<HostSpaceCreditRecord, HostError> {
        let amount_i64 = positive_micro_usd(amount_micro_usd, "revoke")?;
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let space_str = space_id.to_string();
        let current = sqlx::query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = ?",
        )
        .bind(&space_str)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(current) = current else {
            return Err(HostError::InsufficientCredit);
        };
        let current = credit_from_row(&current)?;
        let remaining = current
            .granted_micro_usd
            .saturating_sub(current.spent_micro_usd);
        if amount_micro_usd > remaining {
            return Err(HostError::InsufficientCredit);
        }
        let new_granted = current.granted_micro_usd - amount_micro_usd;
        sqlx::query(
            "UPDATE host_space_credits SET granted_micro_usd = ?, updated_at = ? WHERE space_id = ?",
        )
        .bind(i64::try_from(new_granted).unwrap_or(i64::MAX))
        .bind(now)
        .bind(&space_str)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO host_space_credit_grants \
             (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES (?, ?, 'revoke', ?, ?, ?, ?)",
        )
        .bind(Id::new().to_string())
        .bind(&space_str)
        .bind(-amount_i64)
        .bind(note)
        .bind(created_by.to_string())
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        let record = HostSpaceCreditRecord {
            space_id,
            granted_micro_usd: new_granted,
            spent_micro_usd: current.spent_micro_usd,
            compute_spent_micro_usd: current.compute_spent_micro_usd,
            suspended: current.suspended,
            updated_at: now,
        };
        transaction.commit().await?;
        Ok(record)
    }

    pub async fn set_space_credit_suspended(
        &self,
        space_id: Id,
        suspended: bool,
    ) -> Result<HostSpaceCreditRecord, HostError> {
        let now = Timestamp::now().as_microseconds();
        let space_str = space_id.to_string();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        sqlx::query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES (?, 0, 0, ?, ?) \
             ON CONFLICT(space_id) DO UPDATE SET \
                suspended = excluded.suspended, \
                updated_at = excluded.updated_at",
        )
        .bind(&space_str)
        .bind(i64::from(suspended))
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        let row = sqlx::query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = ?",
        )
        .bind(&space_str)
        .fetch_one(&mut *transaction)
        .await?;
        let record = credit_from_row(&row)?;
        transaction.commit().await?;
        Ok(record)
    }

    /// Grants the Deployment's configured default initial credit at most once per
    /// Account (on that Account's first created Space). Deleting and recreating Spaces
    /// never triggers a second grant.
    pub async fn grant_initial_credit_once(
        &self,
        account_id: Id,
        space_id: Id,
    ) -> Result<bool, HostError> {
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let amount_opt: Option<i64> = sqlx::query_scalar(
            "SELECT default_initial_credit_micro_usd \
             FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let amount = amount_opt.unwrap_or(0);
        if amount <= 0 {
            transaction.commit().await?;
            return Ok(false);
        }
        let account_str = account_id.to_string();
        let space_str = space_id.to_string();
        let claimed = sqlx::query(
            "INSERT INTO host_account_initial_credits \
             (account_id, first_space_id, granted_micro_usd, granted_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT(account_id) DO NOTHING",
        )
        .bind(&account_str)
        .bind(&space_str)
        .bind(amount)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            transaction.commit().await?;
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES (?, ?, 0, 0, ?) \
             ON CONFLICT(space_id) DO UPDATE SET \
                granted_micro_usd = granted_micro_usd + excluded.granted_micro_usd, \
                updated_at = excluded.updated_at",
        )
        .bind(&space_str)
        .bind(amount)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO host_space_credit_grants \
             (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES (?, ?, 'initial', ?, 'Initial welcome credit', NULL, ?)",
        )
        .bind(Id::new().to_string())
        .bind(&space_str)
        .bind(amount)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn record_deployment_usage(
        &self,
        debit: &DeploymentUsageDebit,
    ) -> Result<bool, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let inserted = sqlx::query(
            "INSERT INTO host_deployment_usage \
             (id, idempotency_key, space_id, provider_id, model_id, model_name, \
              uncached_input, cache_read, cache_write, output, reasoning, \
              cost_micro_usd, cache_savings_micro_usd, created_at, month_key, day_key) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(idempotency_key) DO NOTHING",
        )
        .bind(Id::new().to_string())
        .bind(&debit.idempotency_key)
        .bind(debit.space_id.to_string())
        .bind(debit.provider_id.to_string())
        .bind(debit.model_id.map(|id| id.to_string()))
        .bind(&debit.model_name)
        .bind(i64::try_from(debit.usage.uncached_input).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.usage.cache_read).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.usage.cache_write).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.usage.output).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.usage.reasoning).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.cache_savings_micro_usd).unwrap_or(i64::MAX))
        .bind(debit.created_at)
        .bind(&debit.month_key)
        .bind(&debit.day_key)
        .execute(&mut *transaction)
        .await?;
        if inserted.rows_affected() == 0 {
            transaction.commit().await?;
            return Ok(false);
        }
        let cost = i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX);
        sqlx::query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES (?, 0, ?, 0, ?) \
             ON CONFLICT(space_id) DO UPDATE SET \
                spent_micro_usd = spent_micro_usd + excluded.spent_micro_usd, \
                updated_at = excluded.updated_at",
        )
        .bind(debit.space_id.to_string())
        .bind(cost)
        .bind(debit.created_at)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn list_deployment_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> Result<Vec<HostDeploymentUsageRow>, HostError> {
        let mut sql = String::from(
            "SELECT id, idempotency_key, space_id, provider_id, model_id, model_name, \
                    uncached_input, cache_read, cache_write, output, reasoning, \
                    cost_micro_usd, cache_savings_micro_usd, created_at, month_key, day_key \
             FROM host_deployment_usage WHERE 1=1",
        );
        if since_micros.is_some() {
            sql.push_str(" AND created_at >= ?");
        }
        if space_id.is_some() {
            sql.push_str(" AND space_id = ?");
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(since) = since_micros {
            query = query.bind(since);
        }
        if let Some(space_id) = space_id {
            query = query.bind(space_id.to_string());
        }
        let rows = query.fetch_all(&self.pool).await?;
        rows.iter()
            .map(usage_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Records one Hosted Compute slice idempotently and debits the Space
    /// balance in the same transaction.
    ///
    /// A replayed idempotency key inserts nothing, so the balance is debited
    /// exactly once; the returned record is the current one either way.
    pub async fn record_host_compute_usage(
        &self,
        debit: &ComputeUsageDebit,
    ) -> Result<HostSpaceCreditRecord, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let inserted = sqlx::query(
            "INSERT INTO host_deployment_compute_usage \
             (id, idempotency_key, space_id, computer_id, session_id, slice_index, \
              duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, \
              month_key, day_key) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(idempotency_key) DO NOTHING",
        )
        .bind(Id::new().to_string())
        .bind(&debit.idempotency_key)
        .bind(debit.space_id.to_string())
        .bind(debit.computer_id.to_string())
        .bind(&debit.session_id)
        .bind(i64::try_from(debit.slice_index).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.duration_seconds).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.rate_micro_usd_per_hour).unwrap_or(i64::MAX))
        .bind(i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX))
        .bind(debit.created_at)
        .bind(&debit.month_key)
        .bind(&debit.day_key)
        .execute(&mut *transaction)
        .await?;
        let space_str = debit.space_id.to_string();
        // A Free (`$0/hr`) slice never needs a credit row: inserting an empty
        // one would turn the Space's absent balance into a false "exhausted
        // $0/$0" summary. A paid slice still debits only when it inserted.
        if inserted.rows_affected() > 0 && debit.cost_micro_usd > 0 {
            let cost = i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX);
            sqlx::query(
                "INSERT INTO host_space_credits \
                 (space_id, granted_micro_usd, spent_micro_usd, \
                  compute_spent_micro_usd, suspended, updated_at) \
                 VALUES (?, 0, ?, ?, 0, ?) \
                 ON CONFLICT(space_id) DO UPDATE SET \
                    spent_micro_usd = spent_micro_usd + excluded.spent_micro_usd, \
                    compute_spent_micro_usd = \
                        compute_spent_micro_usd + excluded.compute_spent_micro_usd, \
                    updated_at = excluded.updated_at",
            )
            .bind(&space_str)
            .bind(cost)
            .bind(cost)
            .bind(debit.created_at)
            .execute(&mut *transaction)
            .await?;
        }
        let row = sqlx::query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = ?",
        )
        .bind(&space_str)
        .fetch_optional(&mut *transaction)
        .await?;
        let record = match row {
            Some(row) => credit_from_row(&row)?,
            None => HostSpaceCreditRecord {
                space_id: debit.space_id,
                ..HostSpaceCreditRecord::default()
            },
        };
        transaction.commit().await?;
        Ok(record)
    }

    pub async fn list_host_compute_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> Result<Vec<HostComputeUsageRow>, HostError> {
        let mut sql = String::from(
            "SELECT id, idempotency_key, space_id, computer_id, session_id, slice_index, \
                    duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, \
                    month_key, day_key \
             FROM host_deployment_compute_usage WHERE 1=1",
        );
        if since_micros.is_some() {
            sql.push_str(" AND created_at >= ?");
        }
        if space_id.is_some() {
            sql.push_str(" AND space_id = ?");
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(since) = since_micros {
            query = query.bind(since);
        }
        if let Some(space_id) = space_id {
            query = query.bind(space_id.to_string());
        }
        let rows = query.fetch_all(&self.pool).await?;
        rows.iter()
            .map(compute_usage_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Sums billed Hosted Compute seconds per Space without loading the ledger rows.
    pub async fn list_host_compute_seconds(
        &self,
        space_id: Option<Id>,
    ) -> Result<Vec<(Id, u64)>, HostError> {
        let mut sql = String::from(
            "SELECT space_id, COALESCE(SUM(duration_seconds), 0) AS seconds \
             FROM host_deployment_compute_usage WHERE 1=1",
        );
        if space_id.is_some() {
            sql.push_str(" AND space_id = ?");
        }
        sql.push_str(" GROUP BY space_id");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        if let Some(space_id) = space_id {
            query = query.bind(space_id.to_string());
        }
        let rows = query.fetch_all(&self.pool).await?;
        rows.iter()
            .map(|row| {
                let space_id = parse_id_col(row.try_get("space_id")?)?;
                let seconds: i64 = row.try_get("seconds")?;
                Ok((space_id, u64::try_from(seconds.max(0)).unwrap_or(0)))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(Into::into)
    }
}
