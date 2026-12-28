//! Unified SQLite + PostgreSQL storage for Control Plane Deployment Providers,
//! Models, Space Credits, anti-abuse one-time initial grants, and Deployment
//! usage debits.

use std::collections::HashMap;

use neha::id::Id;
use neha::time::Timestamp;
use neha::usage::{ModelPricing, Usage};
use neha_sql::db::{DbRow, is_unique_violation};

#[cfg(any(test, feature = "test-support"))]
use super::rows::{compute_usage_from_row, usage_from_row};
use super::rows::{
    credit_from_row, deployment_config_from_row, ensure_grant_capacity, grant_from_row,
    model_from_row, positive_micro_usd, provider_from_row,
};
use super::{
    HostAccountCreditGrant, HostAccountCreditRecord, HostAccountModelUsage,
    HostComputeAccountUsage, HostComputeDayUsage, HostComputeSpaceUsage, HostComputeUsageAggregate,
    HostComputerUsageGroup, HostDefaultModelUpdate, HostDeploymentConfig,
    HostDeploymentConfigExt as _, HostError, HostModelDayUsage, HostModelRecord,
    HostModelUsageAggregate, HostModelUsageGroup, HostProviderRecord, HostSpaceModelUsage,
    HostStore,
};
#[cfg(any(test, feature = "test-support"))]
use super::{HostComputeUsageRow, HostDeploymentUsageRow};
use crate::control_plane::seam::{ComputeUsageDebit, UsageDebit as DeploymentUsageDebit};

fn usage_from_sums(row: &DbRow) -> Result<Usage, sqlx::Error> {
    Ok(Usage {
        uncached_input: u64::try_from(row.get_i64("uncached_input")?.max(0)).unwrap_or(0),
        cache_read: u64::try_from(row.get_i64("cache_read")?.max(0)).unwrap_or(0),
        cache_write: u64::try_from(row.get_i64("cache_write")?.max(0)).unwrap_or(0),
        output: u64::try_from(row.get_i64("output")?.max(0)).unwrap_or(0),
        reasoning: u64::try_from(row.get_i64("reasoning")?.max(0)).unwrap_or(0),
        web_search_requests: u64::try_from(row.get_i64("web_search_requests")?.max(0)).unwrap_or(0),
    })
}

fn non_negative_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

fn push_deployment_usage_filter(
    q: &mut neha_sql::db::Sql<'_>,
    since_micros: Option<i64>,
    space_id: Option<Id>,
    account_id: Option<Id>,
) {
    if let Some(since) = since_micros {
        q.push(" AND created_at >= ").bind(since);
    }
    if let Some(space_id) = space_id {
        q.push(" AND space_id = ").bind(space_id);
    }
    if let Some(account_id) = account_id {
        q.push(" AND account_id = ").bind(account_id);
    }
}

impl HostStore {
    pub async fn deployment_config(&self) -> Result<HostDeploymentConfig, HostError> {
        Ok(self
            .deployment_config_stored()
            .await?
            .with_environment_rate_default())
    }

    /// Reads the Deployment billing configuration for a single-Space Hosted
    /// Deployment, ignoring multi-Space Credits env vars so the USD/hr compute
    /// fallback is never scaled by `NEHA_CATALOG_CREDITS_PER_USD`.
    pub async fn deployment_config_for_single_space(
        &self,
    ) -> Result<HostDeploymentConfig, HostError> {
        Ok(self
            .deployment_config_stored()
            .await?
            .with_single_space_usd_rate_default())
    }

    async fn deployment_config_stored(&self) -> Result<HostDeploymentConfig, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT managed_models_paused, default_initial_credit_micro_usd, \
                     default_model_id, registration_mode, default_space_quota, updated_at, \
                     hosted_compute_rate_micro_usd_per_hour, hosted_compute_rate_configured, \
                     hosted_compute_paused, web_search_json, catalog_credits_per_usd \
             FROM host_deployment_config WHERE config_key = 'default'",
        );
        let row = exec.fetch_optional(q).await?;
        let Some(row) = row else {
            return Ok(HostDeploymentConfig::default());
        };
        deployment_config_from_row(&row)
    }

    pub async fn set_deployment_config(
        &self,
        config: &HostDeploymentConfig,
    ) -> Result<(), HostError> {
        self.write_deployment_config(config, false, &[]).await?;
        Ok(())
    }

    /// Replaces the Deployment configuration and clears its sealed web-search
    /// key in one transaction when the selected backend or endpoint changed.
    pub async fn set_deployment_config_and_clear_web_search_key(
        &self,
        config: &HostDeploymentConfig,
    ) -> Result<(), HostError> {
        self.write_deployment_config(config, true, &[]).await?;
        Ok(())
    }

    /// Persists the Deployment configuration and refreshes the pricing of the
    /// given catalog-matched Models in the same transaction. Only `pricing_json`
    /// and `updated_at` are written, so a concurrent unpublish or other Model
    /// edit is preserved. Returns how many Models actually changed price.
    pub async fn set_deployment_config_and_sync_catalog_prices(
        &self,
        config: &HostDeploymentConfig,
        prices: &[(Id, ModelPricing)],
    ) -> Result<u64, HostError> {
        self.write_deployment_config(config, false, prices).await
    }

    async fn write_deployment_config(
        &self,
        config: &HostDeploymentConfig,
        clear_web_search_key: bool,
        prices: &[(Id, ModelPricing)],
    ) -> Result<u64, HostError> {
        // An unconfigured rate is an environment default merged in on read;
        // persisting it here would freeze that default as an Operator choice.
        let config = config.clone().normalized_for_persistence();
        let web_search_json = config
            .web_search
            .as_ref()
            .map(|web_search| {
                web_search.validate(true).map_err(HostError::Invalid)?;
                serde_json::to_string(web_search)
                    .map_err(|error| HostError::Invalid(error.to_string()))
            })
            .transpose()?;
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        // Lock the singleton config row first so concurrent resyncs serialize
        // before rewriting any Model price.
        let mut q = exec.sql();
        q.insert("host_deployment_config")
            .col("config_key", "default")
            .col_flag("managed_models_paused", config.managed_models_paused)
            .col(
                "default_initial_credit_micro_usd",
                i64::try_from(config.default_initial_credit_micro_usd).unwrap_or(i64::MAX),
            )
            .col("default_model_id", config.default_model_id)
            .col(
                "registration_mode",
                config.registration_mode.map(|mode| mode.as_str()),
            )
            .col(
                "default_space_quota",
                config.default_space_quota.map(i64::from),
            )
            .col("updated_at", config.updated_at)
            .col(
                "hosted_compute_rate_micro_usd_per_hour",
                i64::try_from(config.hosted_compute_rate_micro_usd_per_hour).unwrap_or(i64::MAX),
            )
            .col_flag(
                "hosted_compute_rate_configured",
                config.hosted_compute_rate_configured,
            )
            .col_flag("hosted_compute_paused", config.hosted_compute_paused)
            .col("web_search_json", web_search_json)
            .col(
                "catalog_credits_per_usd",
                config
                    .catalog_credits_per_usd_configured
                    .then(|| i64::try_from(config.catalog_credits_per_usd).unwrap_or(i64::MAX)),
            )
            .finish()
            .push(
                " ON CONFLICT (config_key) DO UPDATE SET \
                    managed_models_paused = EXCLUDED.managed_models_paused, \
                    default_initial_credit_micro_usd = EXCLUDED.default_initial_credit_micro_usd, \
                    default_model_id = EXCLUDED.default_model_id, \
                    registration_mode = EXCLUDED.registration_mode, \
                    default_space_quota = EXCLUDED.default_space_quota, \
                    updated_at = EXCLUDED.updated_at, \
                    hosted_compute_rate_micro_usd_per_hour = \
                        EXCLUDED.hosted_compute_rate_micro_usd_per_hour, \
                     hosted_compute_rate_configured = EXCLUDED.hosted_compute_rate_configured, \
                      hosted_compute_paused = EXCLUDED.hosted_compute_paused, \
                      web_search_json = EXCLUDED.web_search_json, \
                      catalog_credits_per_usd = EXCLUDED.catalog_credits_per_usd",
            );
        if clear_web_search_key {
            q.push(", sealed_web_search_api_key = NULL");
        }
        exec.execute(q).await?;
        let mut updated = 0u64;
        for (id, pricing) in prices {
            let pricing_json = serde_json::to_string(pricing)
                .map_err(|error| HostError::Invalid(error.to_string()))?;
            let mut q = exec.sql();
            q.push("UPDATE host_models SET pricing_json = ")
                .bind(&pricing_json)
                .push(", updated_at = ")
                .bind(config.updated_at)
                .push(" WHERE id = ")
                .bind(*id)
                .push(" AND (pricing_json IS NULL OR pricing_json != ")
                .bind(&pricing_json)
                .push(")");
            updated = updated.saturating_add(exec.execute(q).await?);
        }
        tx.commit().await?;
        Ok(updated)
    }

    /// Reads the Deployment web-search API key ciphertext from the internal
    /// Control Plane store. It is never part of [`HostDeploymentConfig`] or any
    /// public wire response.
    pub async fn sealed_web_search_api_key(&self) -> Result<Option<Vec<u8>>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT sealed_web_search_api_key FROM host_deployment_config \
             WHERE config_key = 'default'",
        );
        let row = exec.fetch_optional(q).await?;
        row.map(|row| row.get_opt_bytes("sealed_web_search_api_key"))
            .transpose()
            .map(|value| value.flatten())
            .map_err(Into::into)
    }

    /// Atomically replaces or clears the Deployment web-search API key
    /// ciphertext on the singleton config row. `None` clears the key without
    /// changing the public web-search configuration.
    pub async fn set_sealed_web_search_api_key(
        &self,
        sealed_api_key: Option<&[u8]>,
    ) -> Result<(), HostError> {
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.insert("host_deployment_config")
            .col("config_key", "default")
            .col("sealed_web_search_api_key", sealed_api_key)
            .col("updated_at", now)
            .finish()
            .push(
                " ON CONFLICT (config_key) DO UPDATE SET \
                     sealed_web_search_api_key = EXCLUDED.sealed_web_search_api_key, \
                     updated_at = EXCLUDED.updated_at",
            );
        exec.execute(q).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn list_host_providers(&self) -> Result<Vec<HostProviderRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, name, protocol, base_url, vendor, sealed_api_key, enabled, \
                    created_at, updated_at \
             FROM host_providers ORDER BY created_at ASC, id ASC",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(provider_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn host_provider(&self, id: Id) -> Result<Option<HostProviderRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, name, protocol, base_url, vendor, sealed_api_key, enabled, \
                    created_at, updated_at \
             FROM host_providers WHERE id = ",
        )
        .bind(id);
        let row = exec.fetch_optional(q).await?;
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.insert("host_providers")
            .col("id", provider.id)
            .col("name", &provider.name)
            .col("protocol", &provider.protocol)
            .col("base_url", &provider.base_url)
            .col("vendor", provider.vendor.as_deref())
            .col("sealed_api_key", &provider.sealed_api_key)
            .col_flag("enabled", provider.enabled)
            .col("created_at", provider.created_at)
            .col("updated_at", provider.updated_at)
            .finish();
        exec.execute(q).await?;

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
            let mut q = exec.sql();
            q.insert("host_models")
                .col("id", model.id)
                .col("provider_id", model.provider_id)
                .col("name", &model.name)
                .col("display_name", model.display_name.as_deref())
                .col("context_limit", i64::from(model.context_limit))
                .col("max_output", i64::from(model.max_output))
                .col_flag("reads_images", model.reads_images)
                .col_flag("tools", model.tools)
                .col("thinking_json", thinking_json)
                .col("pricing_json", pricing_json)
                .col_flag("published", model.published)
                .col("created_at", model.created_at)
                .col("updated_at", model.updated_at)
                .finish();
            exec.execute(q).await?;
        }

        if let Some(candidate) = adopt_default_model {
            let mut q = exec.sql();
            q.push(
                "INSERT INTO host_deployment_config \
                 (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                  default_model_id, updated_at) \
                 VALUES ('default', 0, 0, ",
            )
            .bind(candidate)
            .push(", ")
            .bind(provider.updated_at)
            .push(
                ") ON CONFLICT (config_key) DO UPDATE SET \
                    default_model_id = COALESCE(host_deployment_config.default_model_id, EXCLUDED.default_model_id), \
                    updated_at = CASE \
                        WHEN host_deployment_config.default_model_id IS NULL THEN EXCLUDED.updated_at \
                        ELSE host_deployment_config.updated_at \
                    END",
            );
            exec.execute(q).await?;
        }

        let mut q = exec.sql();
        q.push("SELECT default_model_id FROM host_deployment_config WHERE config_key = 'default'");
        let default_model_id = exec
            .fetch_optional(q)
            .await?
            .map(|row| row.get_opt_id("default_model_id"))
            .transpose()?
            .flatten();
        tx.commit().await?;
        Ok(default_model_id)
    }

    pub async fn update_host_provider(
        &self,
        provider: &HostProviderRecord,
    ) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE host_providers SET name = ")
            .bind(&provider.name)
            .push(", protocol = ")
            .bind(&provider.protocol)
            .push(", base_url = ")
            .bind(&provider.base_url)
            .push(", vendor = ")
            .bind(provider.vendor.as_deref())
            .push(", sealed_api_key = ")
            .bind(&provider.sealed_api_key)
            .push(", enabled = ")
            .bind_flag(provider.enabled)
            .push(", updated_at = ")
            .bind(provider.updated_at)
            .push(" WHERE id = ")
            .bind(provider.id);
        let updated = exec.execute(q).await?;
        tx.commit().await?;
        Ok(updated > 0)
    }

    pub async fn insert_host_models(
        &self,
        models: &[HostModelRecord],
        adopt_default_model: Option<Id>,
    ) -> Result<Option<Id>, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut provider_enabled = HashMap::new();
        for model in models {
            if let std::collections::hash_map::Entry::Vacant(slot) =
                provider_enabled.entry(model.provider_id)
            {
                let mut q = exec.sql();
                q.push("SELECT enabled FROM host_providers WHERE id = ")
                    .bind(model.provider_id)
                    .for_update();
                let Some(row) = exec.fetch_optional(q).await? else {
                    return Err(HostError::DeploymentProviderNotFound);
                };
                slot.insert(row.get_flag("enabled")?);
            }
        }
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
            let mut q = exec.sql();
            q.insert("host_models")
                .col("id", model.id)
                .col("provider_id", model.provider_id)
                .col("name", &model.name)
                .col("display_name", model.display_name.as_deref())
                .col("context_limit", i64::from(model.context_limit))
                .col("max_output", i64::from(model.max_output))
                .col_flag("reads_images", model.reads_images)
                .col_flag("tools", model.tools)
                .col("thinking_json", thinking_json)
                .col("pricing_json", pricing_json)
                .col_flag("published", model.published)
                .col("created_at", model.created_at)
                .col("updated_at", model.updated_at)
                .finish();
            if let Err(error) = exec.execute(q).await {
                if is_unique_violation(&error) {
                    return Err(HostError::DeploymentModelTaken(model.name.clone()));
                }
                return Err(error.into());
            }
        }
        let adopt_default_model = adopt_default_model.filter(|candidate| {
            models.iter().any(|model| {
                model.id == *candidate && provider_enabled.get(&model.provider_id) == Some(&true)
            })
        });
        if let Some(candidate) = adopt_default_model {
            let now = models.first().map_or(0, |m| m.updated_at);
            let mut q = exec.sql();
            q.push(
                "INSERT INTO host_deployment_config \
                 (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                  default_model_id, updated_at) \
                 VALUES ('default', 0, 0, ",
            )
            .bind(candidate)
            .push(", ")
            .bind(now)
            .push(
                ") ON CONFLICT (config_key) DO UPDATE SET \
                    default_model_id = COALESCE(host_deployment_config.default_model_id, EXCLUDED.default_model_id), \
                    updated_at = CASE \
                        WHEN host_deployment_config.default_model_id IS NULL THEN EXCLUDED.updated_at \
                        ELSE host_deployment_config.updated_at \
                    END",
            );
            exec.execute(q).await?;
        }
        let mut q = exec.sql();
        q.push("SELECT default_model_id FROM host_deployment_config WHERE config_key = 'default'");
        let default_model_id = exec
            .fetch_optional(q)
            .await?
            .map(|row| row.get_opt_id("default_model_id"))
            .transpose()?
            .flatten();
        tx.commit().await?;
        Ok(default_model_id)
    }

    /// Inserts any Models not yet present on `provider_id`, ignoring duplicate
    /// `(provider_id, name)` conflicts and returning the actual number of rows
    /// inserted. Fails with [`HostError::DeploymentProviderNotFound`] if the
    /// Provider was deleted before commit.
    pub async fn insert_missing_host_models(
        &self,
        provider_id: Id,
        models: &[HostModelRecord],
    ) -> Result<usize, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("SELECT id FROM host_providers WHERE id = ")
            .bind(provider_id)
            .for_update();
        if exec.fetch_optional(q).await?.is_none() {
            return Err(HostError::DeploymentProviderNotFound);
        }
        let mut added = 0usize;
        for model in models {
            if model.provider_id != provider_id {
                return Err(HostError::Invalid(
                    "Model provider_id does not match the target Deployment Provider".to_owned(),
                ));
            }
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
            let mut q = exec.sql();
            q.insert("host_models")
                .col("id", model.id)
                .col("provider_id", model.provider_id)
                .col("name", &model.name)
                .col("display_name", model.display_name.as_deref())
                .col("context_limit", i64::from(model.context_limit))
                .col("max_output", i64::from(model.max_output))
                .col_flag("reads_images", model.reads_images)
                .col_flag("tools", model.tools)
                .col("thinking_json", thinking_json)
                .col("pricing_json", pricing_json)
                .col_flag("published", model.published)
                .col("created_at", model.created_at)
                .col("updated_at", model.updated_at)
                .finish()
                .push(" ON CONFLICT (provider_id, name) DO NOTHING");
            let inserted = exec.execute(q).await?;
            added = added.saturating_add(usize::try_from(inserted).unwrap_or(0));
        }
        tx.commit().await?;
        Ok(added)
    }

    pub async fn delete_host_model(&self, id: Id) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut clear = exec.sql();
        clear
            .push(
                "UPDATE host_deployment_config SET default_model_id = NULL \
                 WHERE config_key = 'default' AND default_model_id = ",
            )
            .bind(id);
        exec.execute(clear).await?;
        let mut del = exec.sql();
        del.push("DELETE FROM host_models WHERE id = ").bind(id);
        let deleted = exec.execute(del).await?;
        tx.commit().await?;
        Ok(deleted > 0)
    }

    pub async fn delete_host_provider(&self, id: Id) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let provider_str = id.to_string();

        // Lock the Provider row first so concurrent Model inserts serialize
        // against deletion and can never leave orphaned `host_models` rows.
        let mut q = exec.sql();
        q.push("SELECT id FROM host_providers WHERE id = ")
            .bind(&provider_str)
            .for_update();
        if exec.fetch_optional(q).await?.is_none() {
            tx.commit().await?;
            return Ok(false);
        }

        let mut q = exec.sql();
        q.push(
            "UPDATE host_deployment_config SET default_model_id = NULL \
             WHERE config_key = 'default' AND default_model_id IN \
               (SELECT id FROM host_models WHERE provider_id = ",
        )
        .bind(&provider_str)
        .push(")");
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.push("DELETE FROM host_models WHERE provider_id = ")
            .bind(&provider_str);
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.push("DELETE FROM host_providers WHERE id = ")
            .bind(&provider_str);
        let deleted = exec.execute(q).await?;
        tx.commit().await?;
        Ok(deleted > 0)
    }

    pub async fn list_host_models(
        &self,
        provider_id: Option<Id>,
    ) -> Result<Vec<HostModelRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        if let Some(provider_id) = provider_id {
            q.push(
                "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                        reads_images, tools, thinking_json, pricing_json, published, \
                        created_at, updated_at \
                 FROM host_models WHERE provider_id = ",
            )
            .bind(provider_id)
            .push(" ORDER BY name ASC, id ASC");
        } else {
            q.push(
                "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                        reads_images, tools, thinking_json, pricing_json, published, \
                        created_at, updated_at \
                 FROM host_models ORDER BY provider_id ASC, name ASC, id ASC",
            );
        }
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(model_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn host_model(&self, id: Id) -> Result<Option<HostModelRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, provider_id, name, display_name, context_limit, max_output, \
                    reads_images, tools, thinking_json, pricing_json, published, \
                    created_at, updated_at \
             FROM host_models WHERE id = ",
        )
        .bind(id);
        let row = exec.fetch_optional(q).await?;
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let has_default_config = if !matches!(default_update, HostDefaultModelUpdate::Keep) {
            // Lock `host_deployment_config('default')` BEFORE `host_models` to
            // match `write_deployment_config` and `delete_host_model`, avoiding
            // PostgreSQL ABBA deadlocks. On a fresh database where `'default'`
            // does not yet exist, a `Set(_)` seeds the row with DO NOTHING so a
            // concurrent uncommitted insert blocks here; if `UPDATE host_models`
            // matches 0 rows, we roll back explicitly before returning.
            if matches!(default_update, HostDefaultModelUpdate::Set(_)) {
                let mut q = exec.sql();
                q.push(
                    "INSERT INTO host_deployment_config \
                     (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                      updated_at) \
                     VALUES ('default', 0, 0, 0) ON CONFLICT (config_key) DO NOTHING",
                );
                exec.execute(q).await?;
            }
            let mut q = exec.sql();
            q.push("SELECT 1 FROM host_deployment_config WHERE config_key = 'default'")
                .for_update();
            exec.fetch_optional(q).await?.is_some()
        } else {
            false
        };
        let mut q = exec.sql();
        q.push("UPDATE host_models SET display_name = ")
            .bind(model.display_name.as_deref())
            .push(", context_limit = ")
            .bind(i64::from(model.context_limit))
            .push(", max_output = ")
            .bind(i64::from(model.max_output))
            .push(", reads_images = ")
            .bind_flag(model.reads_images)
            .push(", tools = ")
            .bind_flag(model.tools)
            .push(", thinking_json = ")
            .bind(thinking_json)
            .push(", pricing_json = ")
            .bind(pricing_json)
            .push(", published = ")
            .bind_flag(model.published)
            .push(", updated_at = ")
            .bind(model.updated_at)
            .push(" WHERE id = ")
            .bind(model.id);
        let updated = exec.execute(q).await?;
        if updated == 0 {
            tx.rollback().await?;
            return Ok(false);
        }
        match default_update {
            HostDefaultModelUpdate::Keep => {}
            HostDefaultModelUpdate::Set(id) => {
                let mut q = exec.sql();
                q.push(
                    "INSERT INTO host_deployment_config \
                     (config_key, managed_models_paused, default_initial_credit_micro_usd, \
                      default_model_id, updated_at) \
                     VALUES ('default', 0, 0, ",
                )
                .bind(id)
                .push(", ")
                .bind(model.updated_at)
                .push(
                    ") ON CONFLICT (config_key) DO UPDATE SET \
                        default_model_id = EXCLUDED.default_model_id, \
                        updated_at = EXCLUDED.updated_at",
                );
                exec.execute(q).await?;
            }
            HostDefaultModelUpdate::ClearIf(id) if has_default_config => {
                let mut q = exec.sql();
                q.push("UPDATE host_deployment_config SET default_model_id = NULL, updated_at = ")
                    .bind(model.updated_at)
                    .push(" WHERE config_key = 'default' AND default_model_id = ")
                    .bind(id);
                exec.execute(q).await?;
            }
            HostDefaultModelUpdate::ClearIf(_) => {}
        }
        tx.commit().await?;
        Ok(true)
    }

    pub async fn account_credit(
        &self,
        account_id: Id,
    ) -> Result<Option<HostAccountCreditRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT account_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_account_credits WHERE account_id = ",
        )
        .bind(account_id);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(credit_from_row)
            .transpose()
            .map_err(Into::into)
    }

    pub async fn list_account_credits(&self) -> Result<Vec<HostAccountCreditRecord>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT account_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_account_credits ORDER BY updated_at DESC",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(credit_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn list_account_credit_grants(
        &self,
        account_id: Id,
    ) -> Result<Vec<HostAccountCreditGrant>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, account_id, kind, amount_micro_usd, note, created_by, created_at \
             FROM host_account_credit_grants WHERE account_id = ",
        )
        .bind(account_id)
        .push(" ORDER BY created_at DESC, id DESC");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(grant_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub async fn grant_account_credit(
        &self,
        account_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
        created_by: Id,
    ) -> Result<HostAccountCreditRecord, HostError> {
        let amount_i64 = positive_micro_usd(amount_micro_usd, "grant")?;
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let account_str = account_id.to_string();

        let mut q = exec.sql();
        q.push("SELECT granted_micro_usd FROM host_account_credits WHERE account_id = ")
            .bind(&account_str)
            .for_update();
        let current_granted = exec.fetch_opt_i64(q).await?;
        ensure_grant_capacity(current_granted, amount_i64)?;

        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_account_credits \
             (account_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES (",
        )
        .bind(&account_str)
        .push(", ")
        .bind(amount_i64)
        .push(", 0, 0, ")
        .bind(now)
        .push(
            ") ON CONFLICT (account_id) DO UPDATE SET \
                granted_micro_usd = host_account_credits.granted_micro_usd + EXCLUDED.granted_micro_usd, \
                updated_at = EXCLUDED.updated_at",
        );
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.insert("host_account_credit_grants")
            .col("id", Id::new())
            .col("account_id", &account_str)
            .col("kind", "grant")
            .col("amount_micro_usd", amount_i64)
            .col("note", note)
            .col("created_by", created_by)
            .col("created_at", now)
            .finish();
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.push(
            "SELECT account_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_account_credits WHERE account_id = ",
        )
        .bind(&account_str);
        let row = exec.fetch_one(q).await?;
        let record = credit_from_row(&row)?;
        tx.commit().await?;
        Ok(record)
    }

    pub async fn revoke_account_credit(
        &self,
        account_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
        created_by: Id,
    ) -> Result<HostAccountCreditRecord, HostError> {
        let amount_i64 = positive_micro_usd(amount_micro_usd, "revoke")?;
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let account_str = account_id.to_string();

        let mut q = exec.sql();
        q.push(
            "SELECT account_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_account_credits WHERE account_id = ",
        )
        .bind(&account_str)
        .for_update();
        let current = exec.fetch_optional(q).await?;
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

        let mut q = exec.sql();
        q.push("UPDATE host_account_credits SET granted_micro_usd = ")
            .bind(i64::try_from(new_granted).unwrap_or(i64::MAX))
            .push(", updated_at = ")
            .bind(now)
            .push(" WHERE account_id = ")
            .bind(&account_str);
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.insert("host_account_credit_grants")
            .col("id", Id::new())
            .col("account_id", &account_str)
            .col("kind", "revoke")
            .col("amount_micro_usd", -amount_i64)
            .col("note", note)
            .col("created_by", created_by)
            .col("created_at", now)
            .finish();
        exec.execute(q).await?;

        let record = HostAccountCreditRecord {
            account_id,
            granted_micro_usd: new_granted,
            spent_micro_usd: current.spent_micro_usd,
            compute_spent_micro_usd: current.compute_spent_micro_usd,
            suspended: current.suspended,
            updated_at: now,
        };
        tx.commit().await?;
        Ok(record)
    }

    pub async fn set_account_credit_suspended(
        &self,
        account_id: Id,
        suspended: bool,
    ) -> Result<HostAccountCreditRecord, HostError> {
        let now = Timestamp::now().as_microseconds();
        let account_str = account_id.to_string();
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();

        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_account_credits \
             (account_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES (",
        )
        .bind(&account_str)
        .push(", 0, 0, ")
        .bind_flag(suspended)
        .push(", ")
        .bind(now)
        .push(
            ") ON CONFLICT (account_id) DO UPDATE SET \
                suspended = EXCLUDED.suspended, \
                updated_at = EXCLUDED.updated_at",
        );
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.push(
            "SELECT account_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_account_credits WHERE account_id = ",
        )
        .bind(&account_str);
        let row = exec.fetch_one(q).await?;
        let record = credit_from_row(&row)?;
        tx.commit().await?;
        Ok(record)
    }

    /// Returns whether this Account has redeemed an Account invitation.
    pub async fn has_redeemed_account_invitation(&self, account_id: Id) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM account_invitations WHERE used_by = ")
            .bind(account_id)
            .push(" LIMIT 1");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Grants the Deployment's configured default initial credit at most once
    /// per Account. Does not require the Account to own any Space, and deleting
    /// or recreating Spaces never triggers a second grant.
    pub async fn grant_initial_credit_once(&self, account_id: Id) -> Result<bool, HostError> {
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();

        let mut q = exec.sql();
        q.push(
            "SELECT default_initial_credit_micro_usd \
             FROM host_deployment_config WHERE config_key = 'default'",
        );
        let amount = exec.fetch_opt_i64(q).await?.unwrap_or(0);
        if amount <= 0 {
            tx.commit().await?;
            return Ok(false);
        }
        let account_str = account_id.to_string();

        let mut q = exec.sql();
        q.insert("host_account_initial_credits")
            .col("account_id", &account_str)
            .col("first_space_id", "")
            .col("granted_micro_usd", amount)
            .col("granted_at", now)
            .finish()
            .push(" ON CONFLICT (account_id) DO NOTHING");
        let claimed = exec.execute(q).await?;
        if claimed == 0 {
            tx.commit().await?;
            return Ok(false);
        }

        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_account_credits \
             (account_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
             VALUES (",
        )
        .bind(&account_str)
        .push(", ")
        .bind(amount)
        .push(", 0, 0, ")
        .bind(now)
        .push(
            ") ON CONFLICT (account_id) DO UPDATE SET \
                granted_micro_usd = host_account_credits.granted_micro_usd + EXCLUDED.granted_micro_usd, \
                updated_at = EXCLUDED.updated_at",
        );
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.insert("host_account_credit_grants")
            .col("id", Id::new())
            .col("account_id", &account_str)
            .col("kind", "initial")
            .col("amount_micro_usd", amount)
            .col("note", "Initial welcome credit")
            .col("created_by", Option::<&str>::None)
            .col("created_at", now)
            .finish();
        exec.execute(q).await?;

        tx.commit().await?;
        Ok(true)
    }

    pub async fn record_deployment_usage(
        &self,
        debit: &DeploymentUsageDebit,
        account_id: Option<Id>,
    ) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();

        let mut q = exec.sql();
        q.insert("host_deployment_usage")
            .col("id", Id::new())
            .col("idempotency_key", &debit.idempotency_key)
            .col("space_id", debit.space_id)
            .col("account_id", account_id)
            .col("provider_id", debit.provider_id)
            .col("model_id", debit.model_id)
            .col("model_name", &debit.model_name)
            .col(
                "uncached_input",
                i64::try_from(debit.usage.uncached_input).unwrap_or(i64::MAX),
            )
            .col(
                "cache_read",
                i64::try_from(debit.usage.cache_read).unwrap_or(i64::MAX),
            )
            .col(
                "cache_write",
                i64::try_from(debit.usage.cache_write).unwrap_or(i64::MAX),
            )
            .col(
                "output",
                i64::try_from(debit.usage.output).unwrap_or(i64::MAX),
            )
            .col(
                "reasoning",
                i64::try_from(debit.usage.reasoning).unwrap_or(i64::MAX),
            )
            .col(
                "web_search_requests",
                i64::try_from(debit.usage.web_search_requests).unwrap_or(i64::MAX),
            )
            .col(
                "cost_micro_usd",
                i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX),
            )
            .col(
                "cache_savings_micro_usd",
                i64::try_from(debit.cache_savings_micro_usd).unwrap_or(i64::MAX),
            )
            .col("created_at", debit.created_at)
            .col("month_key", &debit.month_key)
            .col("day_key", &debit.day_key)
            .finish()
            .push(" ON CONFLICT (idempotency_key) DO NOTHING");
        let inserted = exec.execute(q).await?;
        if inserted == 0 {
            tx.commit().await?;
            return Ok(false);
        }

        // A Free (`$0`) hosted search never needs a credit row: inserting an
        // empty one would turn the Account's absent balance into a false
        // "exhausted $0/$0" summary. A paid debit still debits only when it
        // inserted, matching `record_host_compute_usage`.
        if inserted > 0
            && debit.cost_micro_usd > 0
            && let Some(account_id) = account_id
        {
            let cost = i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX);
            let mut q = exec.sql();
            q.push(
                "INSERT INTO host_account_credits \
                 (account_id, granted_micro_usd, spent_micro_usd, suspended, updated_at) \
                 VALUES (",
            )
            .bind(account_id)
            .push(", 0, ")
            .bind(cost)
            .push(", 0, ")
            .bind(debit.created_at)
            .push(
                ") ON CONFLICT (account_id) DO UPDATE SET \
                    spent_micro_usd = host_account_credits.spent_micro_usd + EXCLUDED.spent_micro_usd, \
                    updated_at = EXCLUDED.updated_at",
            );
            exec.execute(q).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn list_deployment_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> Result<Vec<HostDeploymentUsageRow>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT id, idempotency_key, space_id, account_id, provider_id, model_id, model_name, \
                    uncached_input, cache_read, cache_write, output, reasoning, web_search_requests, \
                    cost_micro_usd, cache_savings_micro_usd, created_at, month_key, day_key \
             FROM host_deployment_usage WHERE 1=1",
        );
        if let Some(since) = since_micros {
            q.push(" AND created_at >= ").bind(since);
        }
        if let Some(space_id) = space_id {
            q.push(" AND space_id = ").bind(space_id);
        }
        q.push(" ORDER BY created_at DESC, id DESC");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(usage_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Aggregates Deployment Model usage in SQL along every report dimension
    /// (daily, by Account, by Space, by Model), so the Control Plane never
    /// loads the ledger rows.
    pub async fn deployment_model_usage_aggregate(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
        account_id: Option<Id>,
    ) -> Result<HostModelUsageAggregate, HostError> {
        let mut read = self.begin_repeatable_read().await?;
        let mut exec = read.exec();

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT COUNT(*) AS calls, \
                    CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                    CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                    CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                    CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                    CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                    CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                    CAST(COALESCE(SUM(cache_savings_micro_usd), 0) AS BIGINT) \
                        AS cache_savings_micro_usd \
             FROM host_deployment_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        let totals = exec.fetch_one(q).await?;
        let calls = non_negative_u64(totals.get_i64("calls")?);
        let usage = usage_from_sums(&totals)?;
        let cost_micro_usd = non_negative_u64(totals.get_i64("cost_micro_usd")?);
        let cache_savings_micro_usd = non_negative_u64(totals.get_i64("cache_savings_micro_usd")?);

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT day_key, COUNT(*) AS calls, \
                    CAST(COALESCE(SUM(uncached_input + cache_read + cache_write + output), 0) \
                        AS BIGINT) AS tokens, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd \
             FROM host_deployment_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(" GROUP BY day_key ORDER BY day_key ASC");
        let daily = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostModelDayUsage, sqlx::Error> {
                Ok(HostModelDayUsage {
                    day: row.get_str("day_key")?,
                    calls: non_negative_u64(row.get_i64("calls")?),
                    tokens: non_negative_u64(row.get_i64("tokens")?),
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT account_id, COUNT(*) AS calls, \
                    CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                    CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                    CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                    CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                    CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                    CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd \
             FROM host_deployment_usage WHERE account_id IS NOT NULL",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(" GROUP BY account_id ORDER BY account_id ASC");
        let accounts = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostAccountModelUsage, sqlx::Error> {
                Ok(HostAccountModelUsage {
                    account_id: row.get_id("account_id")?,
                    calls: non_negative_u64(row.get_i64("calls")?),
                    usage: usage_from_sums(row)?,
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT space_id, COUNT(*) AS calls, \
                    CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                    CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                    CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                    CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                    CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                    CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd \
             FROM host_deployment_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(" GROUP BY space_id ORDER BY space_id ASC");
        let spaces = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostSpaceModelUsage, sqlx::Error> {
                Ok(HostSpaceModelUsage {
                    space_id: row.get_id("space_id")?,
                    calls: non_negative_u64(row.get_i64("calls")?),
                    usage: usage_from_sums(row)?,
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT provider_id, model_name, COUNT(*) AS calls, \
                    CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                    CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                    CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                    CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                    CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                    CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                    CAST(COALESCE(SUM(cache_savings_micro_usd), 0) AS BIGINT) \
                        AS cache_savings_micro_usd \
             FROM host_deployment_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(" GROUP BY provider_id, model_name ORDER BY provider_id ASC, model_name ASC");
        let models = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostModelUsageGroup, sqlx::Error> {
                Ok(HostModelUsageGroup {
                    provider_id: row.get_id("provider_id")?,
                    model_name: row.get_str("model_name")?,
                    calls: non_negative_u64(row.get_i64("calls")?),
                    usage: usage_from_sums(row)?,
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                    cache_savings_micro_usd: non_negative_u64(
                        row.get_i64("cache_savings_micro_usd")?,
                    ),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        read.commit().await?;

        Ok(HostModelUsageAggregate {
            calls,
            usage,
            cost_micro_usd,
            cache_savings_micro_usd,
            daily,
            accounts,
            spaces,
            models,
        })
    }

    /// Records one Hosted Compute slice idempotently and debits the paying
    /// Account's balance in the same transaction.
    ///
    /// A replayed idempotency key inserts nothing, so the balance is debited
    /// exactly once; the returned record is the current one either way.
    pub async fn record_host_compute_usage(
        &self,
        debit: &ComputeUsageDebit,
        account_id: Option<Id>,
    ) -> Result<HostAccountCreditRecord, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();

        let mut q = exec.sql();
        q.insert("host_deployment_compute_usage")
            .col("id", Id::new())
            .col("idempotency_key", &debit.idempotency_key)
            .col("space_id", debit.space_id)
            .col("account_id", account_id)
            .col("computer_id", debit.computer_id)
            .col("session_id", &debit.session_id)
            .col(
                "slice_index",
                i64::try_from(debit.slice_index).unwrap_or(i64::MAX),
            )
            .col(
                "duration_seconds",
                i64::try_from(debit.duration_seconds).unwrap_or(i64::MAX),
            )
            .col(
                "rate_micro_usd_per_hour",
                i64::try_from(debit.rate_micro_usd_per_hour).unwrap_or(i64::MAX),
            )
            .col(
                "cost_micro_usd",
                i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX),
            )
            .col("created_at", debit.created_at)
            .col("month_key", &debit.month_key)
            .col("day_key", &debit.day_key)
            .finish()
            .push(" ON CONFLICT (idempotency_key) DO NOTHING");
        let inserted = exec.execute(q).await?;

        let Some(account_id) = account_id else {
            tx.commit().await?;
            return Ok(HostAccountCreditRecord::default());
        };
        let account_str = account_id.to_string();
        // A Free (`$0/hr`) slice never needs a credit row: inserting an empty
        // one would turn the Account's absent balance into a false "exhausted
        // $0/$0" summary. A paid slice still debits only when it inserted.
        if inserted > 0 && debit.cost_micro_usd > 0 {
            let cost = i64::try_from(debit.cost_micro_usd).unwrap_or(i64::MAX);
            let mut q = exec.sql();
            q.push(
                "INSERT INTO host_account_credits \
                 (account_id, granted_micro_usd, spent_micro_usd, \
                  compute_spent_micro_usd, suspended, updated_at) \
                 VALUES (",
            )
            .bind(&account_str)
            .push(", 0, ")
            .bind(cost)
            .push(", ")
            .bind(cost)
            .push(", 0, ")
            .bind(debit.created_at)
            .push(
                ") ON CONFLICT (account_id) DO UPDATE SET \
                    spent_micro_usd = \
                        host_account_credits.spent_micro_usd + EXCLUDED.spent_micro_usd, \
                    compute_spent_micro_usd = \
                        host_account_credits.compute_spent_micro_usd \
                        + EXCLUDED.compute_spent_micro_usd, \
                    updated_at = EXCLUDED.updated_at",
            );
            exec.execute(q).await?;
        }

        let mut q = exec.sql();
        q.push(
            "SELECT account_id, granted_micro_usd, spent_micro_usd, \
                    compute_spent_micro_usd, suspended, updated_at \
             FROM host_account_credits WHERE account_id = ",
        )
        .bind(&account_str);
        let row = exec.fetch_optional(q).await?;
        let record = match row {
            Some(row) => credit_from_row(&row)?,
            None => HostAccountCreditRecord {
                account_id,
                ..HostAccountCreditRecord::default()
            },
        };
        tx.commit().await?;
        Ok(record)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn list_host_compute_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> Result<Vec<HostComputeUsageRow>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT id, idempotency_key, space_id, account_id, computer_id, session_id, slice_index, \
                    duration_seconds, rate_micro_usd_per_hour, cost_micro_usd, created_at, \
                    month_key, day_key \
             FROM host_deployment_compute_usage WHERE 1=1",
        );
        if let Some(since) = since_micros {
            q.push(" AND created_at >= ").bind(since);
        }
        if let Some(space_id) = space_id {
            q.push(" AND space_id = ").bind(space_id);
        }
        q.push(" ORDER BY created_at DESC, id DESC");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(compute_usage_from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Aggregates Hosted Compute usage in SQL along every report dimension
    /// (daily, by Account, by Space, by Computer).
    pub async fn deployment_compute_usage_aggregate(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
        account_id: Option<Id>,
    ) -> Result<HostComputeUsageAggregate, HostError> {
        let mut read = self.begin_repeatable_read().await?;
        let mut exec = read.exec();

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                    CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds \
             FROM host_deployment_compute_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        let totals = exec.fetch_one(q).await?;
        let cost_micro_usd = non_negative_u64(totals.get_i64("cost_micro_usd")?);
        let seconds = non_negative_u64(totals.get_i64("seconds")?);

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT day_key, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                    CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds \
             FROM host_deployment_compute_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(" GROUP BY day_key ORDER BY day_key ASC");
        let daily = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostComputeDayUsage, sqlx::Error> {
                Ok(HostComputeDayUsage {
                    day: row.get_str("day_key")?,
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                    seconds: non_negative_u64(row.get_i64("seconds")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT account_id, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                    CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds, \
                    CAST(COUNT(DISTINCT session_id) AS BIGINT) AS sessions \
             FROM host_deployment_compute_usage WHERE account_id IS NOT NULL",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(" GROUP BY account_id ORDER BY account_id ASC");
        let accounts = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostComputeAccountUsage, sqlx::Error> {
                Ok(HostComputeAccountUsage {
                    account_id: row.get_id("account_id")?,
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                    seconds: non_negative_u64(row.get_i64("seconds")?),
                    sessions: non_negative_u64(row.get_i64("sessions")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT space_id, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                    CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds, \
                    CAST(COUNT(DISTINCT session_id) AS BIGINT) AS sessions \
             FROM host_deployment_compute_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(" GROUP BY space_id ORDER BY space_id ASC");
        let spaces = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostComputeSpaceUsage, sqlx::Error> {
                Ok(HostComputeSpaceUsage {
                    space_id: row.get_id("space_id")?,
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                    seconds: non_negative_u64(row.get_i64("seconds")?),
                    sessions: non_negative_u64(row.get_i64("sessions")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let sessions = spaces
            .iter()
            .fold(0u64, |total, space| total.saturating_add(space.sessions));

        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT computer_id, space_id, sessions, seconds, cost_micro_usd FROM ( \
                SELECT computer_id, \
                       MAX(CASE WHEN rn = 1 THEN space_id END) AS space_id, \
                       CAST(COUNT(DISTINCT session_id) AS BIGINT) AS sessions, \
                       CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds, \
                       CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd \
                FROM ( \
                    SELECT space_id, computer_id, session_id, duration_seconds, \
                           cost_micro_usd, \
                           ROW_NUMBER() OVER ( \
                               PARTITION BY computer_id \
                               ORDER BY created_at DESC, id DESC \
                           ) AS rn \
                    FROM host_deployment_compute_usage WHERE 1=1",
        );
        push_deployment_usage_filter(&mut q, since_micros, space_id, account_id);
        q.push(
            " \
                ) ranked \
                GROUP BY computer_id \
             ) grouped ORDER BY computer_id ASC",
        );
        let computers = exec
            .fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<HostComputerUsageGroup, sqlx::Error> {
                Ok(HostComputerUsageGroup {
                    space_id: row.get_id("space_id")?,
                    computer_id: row.get_id("computer_id")?,
                    sessions: non_negative_u64(row.get_i64("sessions")?),
                    seconds: non_negative_u64(row.get_i64("seconds")?),
                    cost_micro_usd: non_negative_u64(row.get_i64("cost_micro_usd")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        read.commit().await?;

        Ok(HostComputeUsageAggregate {
            cost_micro_usd,
            seconds,
            sessions,
            daily,
            accounts,
            spaces,
            computers,
        })
    }

    /// Sums billed Hosted Compute seconds per Account without loading the ledger rows.
    pub async fn list_host_compute_seconds_by_account(
        &self,
        account_id: Option<Id>,
    ) -> Result<Vec<(Id, u64)>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.non_persistent();
        q.push(
            "SELECT account_id, CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds \
             FROM host_deployment_compute_usage WHERE account_id IS NOT NULL",
        );
        if let Some(account_id) = account_id {
            q.push(" AND account_id = ").bind(account_id);
        }
        q.push(" GROUP BY account_id");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(|row| {
                let account_id = row.get_id("account_id")?;
                let seconds = row.get_i64("seconds")?;
                Ok((account_id, u64::try_from(seconds.max(0)).unwrap_or(0)))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::surface::{StoredWebSearchConfig, WebSearchProviderKind};
    use neha::usage::Usage;

    use super::{DeploymentUsageDebit, HostDeploymentConfig, HostStore};

    #[tokio::test]
    async fn deployment_web_search_config_key_and_usage_round_trip_without_exposing_ciphertext() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");
        let web_search = StoredWebSearchConfig {
            provider: WebSearchProviderKind::DeepSeek,
            price_per_1k_micro_usd: Some(750),
            ..StoredWebSearchConfig::default()
        };
        let mut config = HostDeploymentConfig {
            web_search: Some(web_search.clone()),
            updated_at: 1,
            ..HostDeploymentConfig::default()
        };
        store.set_deployment_config(&config).await.unwrap();
        assert_eq!(
            store.deployment_config().await.unwrap().web_search,
            Some(web_search)
        );

        let sealed = b"sealed-web-search-key".to_vec();
        store
            .set_sealed_web_search_api_key(Some(&sealed))
            .await
            .unwrap();
        assert_eq!(
            store.sealed_web_search_api_key().await.unwrap(),
            Some(sealed.clone())
        );
        let public = serde_json::to_value(&config).expect("the public config JSON");
        assert!(!public.to_string().contains("sealed_web_search_api_key"));
        assert!(!public.to_string().contains("sealed-web-search-key"));

        config.managed_models_paused = true;
        config.updated_at = 2;
        store.set_deployment_config(&config).await.unwrap();
        assert_eq!(
            store.sealed_web_search_api_key().await.unwrap(),
            Some(sealed),
            "an unrelated config write must preserve the sealed key"
        );
        let mut switched = config.clone();
        switched.web_search = Some(StoredWebSearchConfig {
            provider: WebSearchProviderKind::Searxng,
            base_url: Some("http://127.0.0.1:8080".to_owned()),
            price_per_1k_micro_usd: Some(0),
            ..StoredWebSearchConfig::default()
        });
        store
            .set_deployment_config_and_clear_web_search_key(&switched)
            .await
            .unwrap();
        assert_eq!(store.sealed_web_search_api_key().await.unwrap(), None);
        assert_eq!(
            store.deployment_config().await.unwrap().web_search,
            switched.web_search
        );
        store
            .set_sealed_web_search_api_key(Some(b"sealed-web-search-key"))
            .await
            .unwrap();
        let mut invalid = switched.clone();
        invalid.web_search = Some(StoredWebSearchConfig {
            provider: WebSearchProviderKind::Searxng,
            base_url: None,
            price_per_1k_micro_usd: Some(0),
            ..StoredWebSearchConfig::default()
        });
        assert!(
            store
                .set_deployment_config_and_clear_web_search_key(&invalid)
                .await
                .is_err()
        );
        assert_eq!(
            store.sealed_web_search_api_key().await.unwrap(),
            Some(b"sealed-web-search-key".to_vec()),
            "a rejected configuration must not clear the previous key"
        );
        store.set_sealed_web_search_api_key(None).await.unwrap();
        assert_eq!(store.sealed_web_search_api_key().await.unwrap(), None);

        let space = Id::new();
        let account = Id::new();
        let debit = DeploymentUsageDebit {
            idempotency_key: "web-search-usage".to_owned(),
            space_id: space,
            subject: None,
            provider_id: Id::from_deterministic(0, &[b"deployment-web-search"]),
            model_id: None,
            model_name: "DeepSeek Search".to_owned(),
            usage: Usage {
                web_search_requests: 3,
                ..Usage::default()
            },
            cost_micro_usd: 0,
            cache_savings_micro_usd: 0,
            created_at: 3,
            month_key: "2026-12".to_owned(),
            day_key: "2026-12-23".to_owned(),
        };
        assert!(
            store
                .record_deployment_usage(&debit, Some(account))
                .await
                .unwrap()
        );
        assert!(
            !store
                .record_deployment_usage(&debit, Some(account))
                .await
                .unwrap()
        );
        let rows = store
            .list_deployment_usage(None, Some(space))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].account_id, Some(account));
        assert_eq!(rows[0].usage.web_search_requests, 3);
        let aggregate = store
            .deployment_model_usage_aggregate(None, Some(space), Some(account))
            .await
            .unwrap();
        assert_eq!(aggregate.usage.web_search_requests, 3);
        assert!(
            store.account_credit(account).await.unwrap().is_none(),
            "a first $0 hosted search must not fabricate an exhausted $0/$0 credit row"
        );

        let paid = DeploymentUsageDebit {
            idempotency_key: "paid-web-search-usage".to_owned(),
            cost_micro_usd: 1_500,
            created_at: 4,
            ..debit
        };
        assert!(
            store
                .record_deployment_usage(&paid, Some(account))
                .await
                .unwrap()
        );
        let credit = store
            .account_credit(account)
            .await
            .unwrap()
            .expect("a paid hosted search writes its debit");
        assert_eq!(credit.granted_micro_usd, 0);
        assert_eq!(credit.spent_micro_usd, 1_500);
    }

    #[tokio::test]
    async fn insert_refresh_and_catalog_price_sync_reject_conflicts_and_roll_back() {
        use neha::usage::ModelPricing;

        use super::{HostError, HostModelRecord, HostProviderRecord};

        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");

        let provider = HostProviderRecord {
            id: Id::new(),
            name: "Hosted".to_owned(),
            protocol: "chat_completions".to_owned(),
            base_url: "https://api.example.test/v1".to_owned(),
            vendor: None,
            sealed_api_key: b"sealed".to_vec(),
            enabled: true,
            created_at: 1,
            updated_at: 1,
        };
        let make_model = |provider_id: Id, name: &str, published: bool| HostModelRecord {
            id: Id::new(),
            provider_id,
            name: name.to_owned(),
            display_name: None,
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            tools: true,
            thinking: None,
            pricing: published.then(ModelPricing::free),
            published,
            created_at: 2,
            updated_at: 2,
        };

        let first = make_model(provider.id, "alpha", false);
        store
            .insert_host_provider_with_models(&provider, std::slice::from_ref(&first), None)
            .await
            .unwrap();

        // Duplicate insert via `insert_host_models` surfaces typed conflict, not raw DB error.
        let dup = make_model(provider.id, "alpha", false);
        let dup_err = store
            .insert_host_models(std::slice::from_ref(&dup), None)
            .await
            .expect_err("duplicate (provider_id, name) must fail cleanly");
        assert!(matches!(dup_err, HostError::DeploymentModelTaken(ref n) if n == "alpha"));

        // `insert_missing_host_models` skips existing names and reports actual inserts.
        let beta = make_model(provider.id, "beta", false);
        let added = store
            .insert_missing_host_models(provider.id, &[dup.clone(), beta.clone()])
            .await
            .unwrap();
        assert_eq!(added, 1);

        // A catalog sync only rewrites prices and timestamps, counts actual
        // changes, and rolls back the config and all prices on a later failure.
        let synced = ModelPricing::free();
        let catalog_prices = [(first.id, synced.clone()), (beta.id, synced.clone())];
        let config = HostDeploymentConfig {
            catalog_credits_per_usd: 720,
            catalog_credits_per_usd_configured: true,
            updated_at: 20,
            ..HostDeploymentConfig::default()
        };
        assert_eq!(
            store
                .set_deployment_config_and_sync_catalog_prices(&config, &catalog_prices)
                .await
                .unwrap(),
            2
        );
        let repeated = store
            .set_deployment_config_and_sync_catalog_prices(
                &HostDeploymentConfig {
                    updated_at: 30,
                    ..config.clone()
                },
                &catalog_prices,
            )
            .await
            .unwrap();
        assert_eq!(repeated, 0);

        // Fail the second price update after the config and the first price.
        let pool = match &store.pool {
            crate::store::StorePool::Sqlite(pool) => pool,
            #[cfg(feature = "postgres")]
            crate::store::StorePool::Postgres { .. } => unreachable!("SQLite test store"),
        };
        sqlx::query(
            "CREATE TRIGGER _fail_price_sync BEFORE UPDATE OF pricing_json ON host_models \
             WHEN OLD.name = 'beta' BEGIN SELECT RAISE(ABORT, 'price sync failure'); END",
        )
        .execute(pool)
        .await
        .unwrap();
        let failed_pricing = ModelPricing {
            input: 11_000,
            ..ModelPricing::free()
        };
        let failed = store
            .set_deployment_config_and_sync_catalog_prices(
                &HostDeploymentConfig {
                    catalog_credits_per_usd: 800,
                    updated_at: 40,
                    ..config
                },
                &[
                    (first.id, failed_pricing.clone()),
                    (beta.id, failed_pricing),
                ],
            )
            .await;
        assert!(matches!(failed, Err(HostError::Database(_))));
        let stored_config = store.deployment_config().await.unwrap();
        assert_eq!(stored_config.catalog_credits_per_usd, 720);
        assert_eq!(stored_config.updated_at, 30);
        for model_id in [first.id, beta.id] {
            let stored = store.host_model(model_id).await.unwrap().unwrap();
            assert_eq!(stored.pricing, Some(synced.clone()));
            assert!(!stored.published, "sync must not publish a draft Model");
            assert_eq!(stored.updated_at, 20);
        }

        let added_again = store
            .insert_missing_host_models(provider.id, &[dup, beta])
            .await
            .unwrap();
        assert_eq!(added_again, 0);

        // Disabled provider must not adopt a newly inserted model as default.
        let mut disabled_provider = provider.clone();
        disabled_provider.enabled = false;
        assert!(
            store
                .update_host_provider(&disabled_provider)
                .await
                .unwrap()
        );
        let gamma = make_model(provider.id, "gamma", true);
        let default_after = store
            .insert_host_models(std::slice::from_ref(&gamma), Some(gamma.id))
            .await
            .unwrap();
        assert_eq!(default_after, None);

        // After deleting the provider, both helpers fail with DeploymentProviderNotFound
        // and never leave orphaned `host_models` rows.
        assert!(store.delete_host_provider(provider.id).await.unwrap());
        let orphan = make_model(provider.id, "orphan", false);
        assert!(matches!(
            store
                .insert_host_models(std::slice::from_ref(&orphan), None)
                .await,
            Err(HostError::DeploymentProviderNotFound)
        ));
        assert!(matches!(
            store
                .insert_missing_host_models(provider.id, std::slice::from_ref(&orphan))
                .await,
            Err(HostError::DeploymentProviderNotFound)
        ));
        assert!(matches!(
            store.insert_missing_host_models(provider.id, &[]).await,
            Err(HostError::DeploymentProviderNotFound)
        ));
        assert!(store.list_host_models(None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn update_host_model_missing_row_rolls_back_default_config_seed() {
        use super::{HostDefaultModelUpdate, HostModelRecord};

        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("the Host store");

        let missing = HostModelRecord {
            id: Id::new(),
            provider_id: Id::new(),
            name: "missing-model".to_owned(),
            display_name: None,
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: false,
            tools: true,
            thinking: None,
            pricing: None,
            published: true,
            created_at: 1,
            updated_at: 2,
        };

        let updated = store
            .update_host_model(&missing, HostDefaultModelUpdate::Set(missing.id))
            .await
            .unwrap();
        assert!(!updated, "updating a nonexistent Model must return false");

        let pool = match &store.pool {
            crate::store::StorePool::Sqlite(pool) => pool,
            #[cfg(feature = "postgres")]
            crate::store::StorePool::Postgres { .. } => unreachable!("SQLite test store"),
        };
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM host_deployment_config WHERE config_key = 'default'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            count, 0,
            "missing-Model update must roll back the pre-lock config seed row"
        );
    }
}
