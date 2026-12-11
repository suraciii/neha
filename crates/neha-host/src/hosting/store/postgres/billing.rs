//! PostgreSQL storage for Control Plane Deployment Providers, Models, Space Credits,
//! anti-abuse one-time initial grants, and Deployment usage debits.

use neha::id::Id;
use neha::time::Timestamp;
use sqlx::Row as _;

use neha_space::postgres::{pg_query, pg_query_scalar};

use super::{HostError, PostgresHostStore};
use crate::hosting::seam::{ComputeUsageDebit, UsageDebit as DeploymentUsageDebit};
use crate::hosting::store::{
    HostComputeUsageRow, HostDefaultModelUpdate, HostDeploymentConfig,
    HostDeploymentConfigExt as _, HostDeploymentUsageRow, HostModelRecord, HostProviderRecord,
    HostSpaceCreditGrant, HostSpaceCreditRecord,
};

use crate::hosting::store::host_rows::{
    ensure_grant_capacity, parse_id_col, positive_micro_usd,
    postgres::{
        compute_usage_from_row, credit_from_row, deployment_config_from_row, grant_from_row,
        model_from_row, provider_from_row, usage_from_row,
    },
};

impl PostgresHostStore {
    pub async fn deployment_config(&self) -> Result<HostDeploymentConfig, HostError> {
        let row = pg_query(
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
        pg_query(
            "INSERT INTO host_deployment_config \
             (config_key, managed_models_paused, default_initial_credit_micro_usd, \
              default_model_id, registration_mode, default_space_quota, updated_at, \
              hosted_compute_rate_micro_usd_per_hour, hosted_compute_rate_configured, \
              hosted_compute_paused) \
             VALUES ('default', $1, $2, $3, $4, $5, $6, $7, $8, $9) \
             ON CONFLICT(config_key) DO UPDATE SET \
                managed_models_paused = EXCLUDED.managed_models_paused, \
                default_initial_credit_micro_usd = EXCLUDED.default_initial_credit_micro_usd, \
                default_model_id = EXCLUDED.default_model_id, \
                registration_mode = EXCLUDED.registration_mode, \
                default_space_quota = EXCLUDED.default_space_quota, \
                updated_at = EXCLUDED.updated_at, \
                hosted_compute_rate_micro_usd_per_hour = \
                    EXCLUDED.hosted_compute_rate_micro_usd_per_hour, \
                hosted_compute_rate_configured = EXCLUDED.hosted_compute_rate_configured, \
                hosted_compute_paused = EXCLUDED.hosted_compute_paused",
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
        let rows = pg_query(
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
        let row = pg_query(
            "SELECT id, name, protocol, base_url, vendor, sealed_api_key, enabled, \
                    created_at, updated_at \
             FROM host_providers WHERE id = $1",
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
        let mut transaction = self.pool.begin().await?;
        pg_query(
            "INSERT INTO host_providers \
             (id, name, protocol, base_url, vendor, sealed_api_key, enabled, created_at, updated_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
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
            pg_query(
                "INSERT INTO host_models \
                 (id, provider_id, name, display_name, context_limit, max_output, \
                  reads_images, tools, thinking_json, pricing_json, published, \
                  created_at, updated_at) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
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
            pg_query(
                "INSERT INTO host_deployment_config \
                 (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                  default_model_id, updated_at) \
                 VALUES ('default', 0, 0, $1, $2) \
                 ON CONFLICT(config_key) DO UPDATE SET \
                    default_model_id = COALESCE(host_deployment_config.default_model_id, EXCLUDED.default_model_id), \
                    updated_at = CASE \
                        WHEN host_deployment_config.default_model_id IS NULL THEN EXCLUDED.updated_at \
                        ELSE host_deployment_config.updated_at \
                    END",
            )
            .bind(candidate.to_string())
            .bind(provider.updated_at)
            .execute(&mut *transaction)
            .await?;
        }
        let default_model_id: Option<Option<String>> = pg_query_scalar(
            "SELECT default_model_id FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_optional(&mut *transaction)
        .await?;
        let default_model_id = default_model_id.flatten().map(parse_id_col).transpose()?;
        transaction.commit().await?;
        Ok(default_model_id)
    }

    pub async fn delete_host_provider(&self, id: Id) -> Result<bool, HostError> {
        let mut transaction = self.pool.begin().await?;
        let provider_str = id.to_string();
        pg_query(
            "UPDATE host_deployment_config SET default_model_id = NULL \
             WHERE config_key = 'default' AND default_model_id IN \
               (SELECT id FROM host_models WHERE provider_id = $1)",
        )
        .bind(&provider_str)
        .execute(&mut *transaction)
        .await?;
        pg_query("DELETE FROM host_models WHERE provider_id = $1")
            .bind(&provider_str)
            .execute(&mut *transaction)
            .await?;
        let deleted = pg_query("DELETE FROM host_providers WHERE id = $1")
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
            pg_query(
                "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                        reads_images, tools, thinking_json, pricing_json, published, \
                        created_at, updated_at \
                 FROM host_models WHERE provider_id = $1 ORDER BY name ASC, id ASC",
            )
            .bind(provider_id.to_string())
            .fetch_all(&self.pool)
            .await?
        } else {
            pg_query(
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
        let row = pg_query(
            "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                    reads_images, tools, thinking_json, pricing_json, published, \
                    created_at, updated_at \
             FROM host_models WHERE id = $1",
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
        let mut transaction = self.pool.begin().await?;
        let updated = pg_query(
            "UPDATE host_models SET \
                display_name = $1, context_limit = $2, max_output = $3, \
                reads_images = $4, tools = $5, thinking_json = $6, pricing_json = $7, \
                published = $8, updated_at = $9 \
             WHERE id = $10",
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
                    pg_query(
                        "INSERT INTO host_deployment_config \
                         (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                          default_model_id, updated_at) \
                         VALUES ('default', 0, 0, $1, $2) \
                         ON CONFLICT(config_key) DO UPDATE SET \
                            default_model_id = EXCLUDED.default_model_id, \
                            updated_at = EXCLUDED.updated_at",
                    )
                    .bind(id.to_string())
                    .bind(model.updated_at)
                    .execute(&mut *transaction)
                    .await?;
                }
                HostDefaultModelUpdate::ClearIf(id) => {
                    pg_query(
                        "UPDATE host_deployment_config \
                         SET default_model_id = NULL, updated_at = $1 \
                         WHERE config_key = 'default' AND default_model_id = $2",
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
        let row = pg_query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = $1",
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
        let rows = pg_query(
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
        let rows = pg_query(
            "SELECT id, space_id, kind, amount_micro_usd, note, created_by, created_at \
             FROM host_space_credit_grants WHERE space_id = $1 \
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
        let mut transaction = self.pool.begin().await?;
        let space_str = space_id.to_string();
        let current_granted: Option<i64> = pg_query_scalar(
            "SELECT granted_micro_usd FROM host_space_credits WHERE space_id = $1 FOR UPDATE",
        )
        .bind(&space_str)
        .fetch_optional(&mut *transaction)
        .await?;
        ensure_grant_capacity(current_granted, amount_i64)?;
        pg_query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES ($1, $2, 0, 0, $3) \
             ON CONFLICT(space_id) DO UPDATE SET \
                granted_micro_usd = host_space_credits.granted_micro_usd + EXCLUDED.granted_micro_usd, \
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&space_str)
        .bind(amount_i64)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        pg_query(
            "INSERT INTO host_space_credit_grants \
             (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES ($1, $2, 'grant', $3, $4, $5, $6)",
        )
        .bind(Id::new().to_string())
        .bind(&space_str)
        .bind(amount_i64)
        .bind(note)
        .bind(created_by.to_string())
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        let row = pg_query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = $1",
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
        let mut transaction = self.pool.begin().await?;
        let space_str = space_id.to_string();
        let current = pg_query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = $1 FOR UPDATE",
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
        pg_query(
            "UPDATE host_space_credits SET granted_micro_usd = $1, updated_at = $2 WHERE space_id = $3",
        )
        .bind(i64::try_from(new_granted).unwrap_or(i64::MAX))
        .bind(now)
        .bind(&space_str)
        .execute(&mut *transaction)
        .await?;
        pg_query(
            "INSERT INTO host_space_credit_grants \
             (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES ($1, $2, 'revoke', $3, $4, $5, $6)",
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
        let mut transaction = self.pool.begin().await?;
        pg_query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES ($1, 0, 0, $2, $3) \
             ON CONFLICT(space_id) DO UPDATE SET \
                suspended = EXCLUDED.suspended, \
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&space_str)
        .bind(i64::from(suspended))
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        let row = pg_query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = $1",
        )
        .bind(&space_str)
        .fetch_one(&mut *transaction)
        .await?;
        let record = credit_from_row(&row)?;
        transaction.commit().await?;
        Ok(record)
    }

    pub async fn grant_initial_credit_once(
        &self,
        account_id: Id,
        space_id: Id,
    ) -> Result<bool, HostError> {
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self.pool.begin().await?;
        let amount_opt: Option<i64> = pg_query_scalar(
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
        let claimed = pg_query(
            "INSERT INTO host_account_initial_credits \
             (account_id, first_space_id, granted_micro_usd, granted_at) \
             VALUES ($1, $2, $3, $4) ON CONFLICT(account_id) DO NOTHING",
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
        pg_query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES ($1, $2, 0, 0, $3) \
             ON CONFLICT(space_id) DO UPDATE SET \
                granted_micro_usd = host_space_credits.granted_micro_usd + EXCLUDED.granted_micro_usd, \
                updated_at = EXCLUDED.updated_at",
        )
        .bind(&space_str)
        .bind(amount)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        pg_query(
            "INSERT INTO host_space_credit_grants \
             (id, space_id, kind, amount_micro_usd, note, created_by, created_at) \
             VALUES ($1, $2, 'initial', $3, 'Initial welcome credit', NULL, $4)",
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
        let mut transaction = self.pool.begin().await?;
        let inserted = pg_query(
            "INSERT INTO host_deployment_usage \
             (id, idempotency_key, space_id, provider_id, model_id, model_name, \
              uncached_input, cache_read, cache_write, output, reasoning, \
              cost_micro_usd, cache_savings_micro_usd, created_at, month_key, day_key) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) \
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
        pg_query(
            "INSERT INTO host_space_credits \
             (space_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES ($1, 0, $2, 0, $3) \
             ON CONFLICT(space_id) DO UPDATE SET \
                spent_micro_usd = host_space_credits.spent_micro_usd + EXCLUDED.spent_micro_usd, \
                updated_at = EXCLUDED.updated_at",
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
        let mut idx = 1usize;
        if since_micros.is_some() {
            sql.push_str(&format!(" AND created_at >= ${idx}"));
            idx += 1;
        }
        if space_id.is_some() {
            sql.push_str(&format!(" AND space_id = ${idx}"));
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).persistent(false);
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
        let mut transaction = self.pool.begin().await?;
        let inserted = pg_query(
            "INSERT INTO host_deployment_compute_usage \
             (id, idempotency_key, space_id, computer_id, session_id, slice_index, \
              duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, \
              month_key, day_key) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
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
            pg_query(
                "INSERT INTO host_space_credits \
                 (space_id, granted_micro_usd, spent_micro_usd, \
                  compute_spent_micro_usd, suspended, updated_at) \
                 VALUES ($1, 0, $2, $3, 0, $4) \
                 ON CONFLICT(space_id) DO UPDATE SET \
                    spent_micro_usd = \
                        host_space_credits.spent_micro_usd + EXCLUDED.spent_micro_usd, \
                    compute_spent_micro_usd = \
                        host_space_credits.compute_spent_micro_usd \
                        + EXCLUDED.compute_spent_micro_usd, \
                    updated_at = EXCLUDED.updated_at",
            )
            .bind(&space_str)
            .bind(cost)
            .bind(cost)
            .bind(debit.created_at)
            .execute(&mut *transaction)
            .await?;
        }
        let row = pg_query(
            "SELECT space_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_space_credits WHERE space_id = $1",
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
        let mut idx = 1usize;
        if since_micros.is_some() {
            sql.push_str(&format!(" AND created_at >= ${idx}"));
            idx += 1;
        }
        if space_id.is_some() {
            sql.push_str(&format!(" AND space_id = ${idx}"));
        }
        sql.push_str(" ORDER BY created_at DESC, id DESC");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).persistent(false);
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
            "SELECT space_id, COALESCE(SUM(duration_seconds), 0)::BIGINT AS seconds \
             FROM host_deployment_compute_usage WHERE TRUE",
        );
        if space_id.is_some() {
            sql.push_str(" AND space_id = $1");
        }
        sql.push_str(" GROUP BY space_id");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).persistent(false);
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

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn postgres_compute_billing_contract() {
        let Some(url) = neha_space::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_space::postgres::test_pool(&url)
            .await
            .expect("a PostgreSQL fixture");
        let store = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .expect("the PostgreSQL Host store");
        crate::hosting::store::security_tests::compute_billing_contract(&store).await;
        pool.close().await;
    }
}
