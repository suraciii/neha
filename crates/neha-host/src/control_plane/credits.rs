//! Control Plane Account credit pools, grant/revoke audit operations,
//! self-service Account billing views, Host Deployment usage analytics, and
//! the Space-facing credit seam.

use std::collections::{BTreeMap, HashMap, HashSet};

use neha::id::Id;
use neha::surface::{AccountCreditSummary, ProviderProtocol, UsagePeriod, WebSearchMode};
use neha::time::Timestamp;
use neha::usage::{
    ComputePolicy, MAX_CATALOG_CREDITS_PER_USD, MIN_CATALOG_CREDITS_PER_USD, Usage,
    UsageKindFilter, scale_catalog_pricing_to_credits,
};

use super::seam::{ComputeUsageDebit, UsageDebit};
use neha_record::billing::{build_credit_summary_with_compute, period_start_micros};

use super::routes::BillingConfigResponse;
use super::store::{
    HostAccountCreditRecord, HostComputeUsageAggregate, HostDeploymentConfig, HostError,
    HostModelUsageAggregate, HostProviderRecord,
};
use super::{ControlPlane, HostAccount, HostingError};

/// Largest Hosted Compute hourly rate an Operator may configure ($1000/hr).
///
/// The rate is an integer micro-USD value, so this only guards against an
/// obvious input mistake (for example an extra order of magnitude) rather than
/// expressing a business cap.
const MAX_HOSTED_COMPUTE_RATE_MICRO_USD_PER_HOUR: u64 = 1_000_000_000;

pub use neha_host_api::credits::{
    AccountBillingOverview, AccountSpaceUsageRow, AccountUsageSummary, AdminAccountCreditDetail,
    AdminAccountCreditRow, AdminAccountUsageRow, AdminBillingConfigPatch, AdminComputerUsageRow,
    AdminCreditAdjustmentResponse, AdminCreditBalanceView, AdminCreditsOverview, AdminDailyUsage,
    AdminModelUsageRow, AdminSpaceUsageRow, AdminUsageSummary,
};

impl From<&HostAccountCreditRecord> for AdminCreditBalanceView {
    fn from(record: &HostAccountCreditRecord) -> Self {
        Self {
            account_id: record.account_id,
            granted_micro_usd: record.granted_micro_usd,
            spent_micro_usd: record.spent_micro_usd,
            compute_spent_micro_usd: record.compute_spent_micro_usd,
            suspended: record.suspended,
            updated_at: record.updated_at,
        }
    }
}

impl ControlPlane {
    async fn effective_deployment_config(&self) -> Result<HostDeploymentConfig, HostError> {
        if self.single_origin() {
            self.store.deployment_config_for_single_space().await
        } else {
            self.store.deployment_config().await
        }
    }

    /// Reads the Deployment billing configuration (including Hosted Compute
    /// rate and pause state) for an Operator.
    pub async fn admin_billing_config(
        &self,
        operator: &HostAccount,
    ) -> Result<HostDeploymentConfig, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Deployment billing")
            .await?;
        Ok(self.effective_deployment_config().await?)
    }

    /// Updates global Deployment billing configuration (pause kill switch, initial credit, default model).
    ///
    /// A single-Space deployment accepts the Hosted Compute rate and pause
    /// switches: they price the one Space its Operator already owns. Every
    /// other field configures the multi-Space directory and stays refused.
    pub async fn admin_update_billing_config(
        &self,
        operator: &HostAccount,
        patch: AdminBillingConfigPatch,
    ) -> Result<BillingConfigResponse, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment billing")
            .await?;
        let compute_only = patch.managed_models_paused.is_none()
            && patch.default_initial_credit_micro_usd.is_none()
            && patch.default_model_id.is_none()
            && patch.catalog_credits_per_usd.is_none()
            && patch.resync_catalog_prices.is_none();
        if !compute_only {
            self.reject_single_origin_mutation()?;
        }
        let mut config = self.effective_deployment_config().await?;
        let effective_rate = config.hosted_compute_rate_micro_usd_per_hour;
        let mut compute_policy_changed = false;
        if let Some(paused) = patch.managed_models_paused {
            config.managed_models_paused = paused;
        }
        if let Some(rate) = patch.hosted_compute_rate_micro_usd_per_hour {
            if rate > MAX_HOSTED_COMPUTE_RATE_MICRO_USD_PER_HOUR {
                return Err(HostingError::Message(
                    "hosted compute rate is too large".to_owned(),
                ));
            }
            compute_policy_changed |= explicit_rate_changes(effective_rate, Some(rate));
            config.hosted_compute_rate_micro_usd_per_hour = rate;
            config.hosted_compute_rate_configured = true;
        }
        if let Some(paused) = patch.hosted_compute_paused {
            compute_policy_changed |= paused != config.hosted_compute_paused;
            config.hosted_compute_paused = paused;
        }
        if let Some(initial) = patch.default_initial_credit_micro_usd {
            config.default_initial_credit_micro_usd = initial;
        }
        if let Some(scale) = patch.catalog_credits_per_usd {
            if !(MIN_CATALOG_CREDITS_PER_USD..=MAX_CATALOG_CREDITS_PER_USD).contains(&scale) {
                return Err(HostingError::Message(format!(
                    "catalog_credits_per_usd must be between {MIN_CATALOG_CREDITS_PER_USD} and {MAX_CATALOG_CREDITS_PER_USD}"
                )));
            }
            config.catalog_credits_per_usd = scale;
            config.catalog_credits_per_usd_configured = true;
        }
        if let Some(default_model_id) = patch.default_model_id {
            if let Some(id) = default_model_id {
                let model = self
                    .store
                    .host_model(id)
                    .await?
                    .ok_or(HostingError::NotFound("no such Deployment Model"))?;
                if !model.published || !model.tools {
                    return Err(HostingError::Message(
                        "the Deployment default Model must be published and support tool calls"
                            .to_owned(),
                    ));
                }
            }
            config.default_model_id = default_model_id;
        }
        // Load the catalog before persisting anything so an unavailable catalog
        // never leaves a half-applied scale update when resync was requested.
        let resync_catalog = if patch.resync_catalog_prices == Some(true) {
            Some(
                self.catalog
                    .catalog()
                    .await
                    .map_err(|error| HostingError::Message(error.to_string()))?,
            )
        } else {
            None
        };
        let now = Timestamp::now().as_microseconds();
        config.updated_at = now;
        let resynced_models = if let Some(catalog) = resync_catalog {
            // Price with the effective scale before persistence normalization so
            // the Models match the scale this request commits and returns.
            let catalog_scale = config.catalog_credits_per_usd;
            let providers: HashMap<Id, HostProviderRecord> = self
                .store
                .list_host_providers()
                .await?
                .into_iter()
                .map(|provider| (provider.id, provider))
                .collect();
            let models = self.store.list_host_models(None).await?;
            let mut prices = Vec::new();
            for model in models {
                let Some(provider) = providers.get(&model.provider_id) else {
                    continue;
                };
                let Ok(protocol) = serde_json::from_value::<ProviderProtocol>(
                    serde_json::Value::String(provider.protocol.clone()),
                ) else {
                    continue;
                };
                let matched =
                    catalog.lookup_model(provider.vendor.as_deref(), &model.name, protocol);
                let Some(raw_pricing) = matched.and_then(|item| item.pricing) else {
                    continue;
                };
                prices.push((
                    model.id,
                    scale_catalog_pricing_to_credits(&raw_pricing, catalog_scale),
                ));
            }
            Some(
                self.store
                    .set_deployment_config_and_sync_catalog_prices(&config, &prices)
                    .await?,
            )
        } else {
            self.store.set_deployment_config(&config).await?;
            None
        };
        let refreshed = self.effective_deployment_config().await?;
        compute_policy_changed |=
            refreshed.hosted_compute_rate_micro_usd_per_hour != effective_rate;
        if compute_policy_changed && let Ok(control) = self.space_control() {
            let space_ids: Vec<Id> = self
                .store
                .all_space_rows()
                .await?
                .into_iter()
                .filter(|space| {
                    space.deleted_at.is_none()
                        && space.status != crate::control_plane::SpaceStatus::Deleted
                })
                .map(|space| space.id)
                .collect();
            control.notify_compute_policy_changed(&space_ids).await;
        }
        Ok(BillingConfigResponse {
            config: refreshed,
            resynced_models,
        })
    }

    /// Lists all Accounts and their Deployment credit balances with committed exposure totals.
    pub async fn admin_list_account_credits(
        &self,
        operator: &HostAccount,
    ) -> Result<AdminCreditsOverview, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Account credits")
            .await?;
        let config = self.effective_deployment_config().await?;
        let accounts = self.store.all_accounts().await?;
        let credits: HashMap<Id, HostAccountCreditRecord> = self
            .store
            .list_account_credits()
            .await?
            .into_iter()
            .map(|c| (c.account_id, c))
            .collect();
        let space_counts = self.store.active_space_counts_by_account().await?;
        let compute_seconds_by_account: HashMap<Id, u64> = self
            .store
            .list_host_compute_seconds_by_account(None)
            .await?
            .into_iter()
            .collect();
        let total_compute_seconds = compute_seconds_by_account
            .values()
            .fold(0u64, |total, seconds| total.saturating_add(*seconds));

        let mut total_granted = 0u64;
        let mut total_spent = 0u64;
        let mut total_compute_spent = 0u64;
        let mut active_remaining = 0u64;
        let mut rows = Vec::with_capacity(accounts.len());

        for account in accounts {
            let credit =
                credits
                    .get(&account.id)
                    .cloned()
                    .unwrap_or_else(|| HostAccountCreditRecord {
                        account_id: account.id,
                        ..HostAccountCreditRecord::default()
                    });
            let remaining = credit
                .granted_micro_usd
                .saturating_sub(credit.spent_micro_usd);
            total_granted = total_granted.saturating_add(credit.granted_micro_usd);
            total_spent = total_spent.saturating_add(credit.spent_micro_usd);
            total_compute_spent =
                total_compute_spent.saturating_add(credit.compute_spent_micro_usd);
            if account.status != "disabled" {
                active_remaining = active_remaining.saturating_add(remaining);
            }
            rows.push(AdminAccountCreditRow {
                account_id: account.id,
                email: account.email,
                username: account.username,
                display_name: account.display_name,
                account_status: account.status,
                space_count: space_counts.get(&account.id).copied().unwrap_or(0),
                granted_micro_usd: credit.granted_micro_usd,
                spent_micro_usd: credit.spent_micro_usd,
                compute_spent_micro_usd: credit.compute_spent_micro_usd,
                compute_seconds: compute_seconds_by_account
                    .get(&account.id)
                    .copied()
                    .unwrap_or(0),
                remaining_micro_usd: remaining,
                suspended: credit.suspended,
                updated_at: credit.updated_at,
            });
        }
        rows.sort_by(|a, b| {
            b.remaining_micro_usd
                .cmp(&a.remaining_micro_usd)
                .then_with(|| a.display_name.cmp(&b.display_name))
        });

        Ok(AdminCreditsOverview {
            config,
            compute_supported: !self.single_origin(),
            total_granted_micro_usd: total_granted,
            total_spent_micro_usd: total_spent,
            total_compute_spent_micro_usd: total_compute_spent,
            total_compute_seconds,
            active_remaining_exposure_micro_usd: active_remaining,
            accounts: rows,
        })
    }

    /// Returns one Account's credit balance and immutable grant/revoke audit ledger.
    pub async fn admin_account_credit_detail(
        &self,
        operator: &HostAccount,
        account_id: Id,
    ) -> Result<AdminAccountCreditDetail, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Account credits")
            .await?;
        let account = self
            .store
            .account(account_id)
            .await?
            .ok_or(HostingError::NotFound("no such Account"))?;
        let credit = self
            .store
            .account_credit(account_id)
            .await?
            .unwrap_or_else(|| HostAccountCreditRecord {
                account_id,
                ..HostAccountCreditRecord::default()
            });
        let remaining = credit
            .granted_micro_usd
            .saturating_sub(credit.spent_micro_usd);
        let space_count = u32::try_from(
            self.store
                .active_space_ids_for_account(account_id)
                .await?
                .len(),
        )
        .unwrap_or(u32::MAX);
        let compute_seconds = self
            .store
            .list_host_compute_seconds_by_account(Some(account_id))
            .await?
            .into_iter()
            .map(|(_, seconds)| seconds)
            .fold(0u64, u64::saturating_add);
        let grants = self.store.list_account_credit_grants(account_id).await?;
        Ok(AdminAccountCreditDetail {
            account: AdminAccountCreditRow {
                account_id: account.id,
                email: account.email,
                username: account.username,
                display_name: account.display_name,
                account_status: account.status,
                space_count,
                granted_micro_usd: credit.granted_micro_usd,
                spent_micro_usd: credit.spent_micro_usd,
                compute_spent_micro_usd: credit.compute_spent_micro_usd,
                compute_seconds,
                remaining_micro_usd: remaining,
                suspended: credit.suspended,
                updated_at: credit.updated_at,
            },
            grants,
        })
    }

    /// Wakes every active Space this Account belongs to so running Hosted
    /// Computers immediately re-check admission after a balance or suspension change.
    async fn notify_account_spaces_compute_changed(&self, account_id: Id) {
        if let Ok(control) = self.space_control()
            && let Ok(space_ids) = self.store.active_space_ids_for_account(account_id).await
            && !space_ids.is_empty()
        {
            control.notify_compute_policy_changed(&space_ids).await;
        }
    }

    /// Grants positive Deployment credit to one Account (Operator only).
    pub async fn admin_grant_account_credit(
        &self,
        operator: &HostAccount,
        account_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
    ) -> Result<HostAccountCreditRecord, HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator grants Account credits")
            .await?;
        self.reject_single_origin_mutation()?;
        self.store
            .account(account_id)
            .await?
            .ok_or(HostingError::NotFound("no such Account"))?;
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        let record = self
            .store
            .grant_account_credit(account_id, amount_micro_usd, note, operator.id)
            .await?;
        self.notify_account_spaces_compute_changed(account_id).await;
        Ok(record)
    }

    /// Revokes remaining Deployment credit from one Account (Operator only).
    pub async fn admin_revoke_account_credit(
        &self,
        operator: &HostAccount,
        account_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
    ) -> Result<HostAccountCreditRecord, HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator revokes Account credits")
            .await?;
        self.reject_single_origin_mutation()?;
        self.store
            .account(account_id)
            .await?
            .ok_or(HostingError::NotFound("no such Account"))?;
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        let record = self
            .store
            .revoke_account_credit(account_id, amount_micro_usd, note, operator.id)
            .await?;
        self.notify_account_spaces_compute_changed(account_id).await;
        Ok(record)
    }

    /// Suspends or resumes one Account's access to Deployment hosted resources (Operator only).
    pub async fn admin_set_account_credit_suspended(
        &self,
        operator: &HostAccount,
        account_id: Id,
        suspended: bool,
    ) -> Result<HostAccountCreditRecord, HostingError> {
        self.require_fresh_operator(operator, "only an Operator suspends Account credits")
            .await?;
        self.reject_single_origin_mutation()?;
        self.store
            .account(account_id)
            .await?
            .ok_or(HostingError::NotFound("no such Account"))?;
        let record = self
            .store
            .set_account_credit_suspended(account_id, suspended)
            .await?;
        self.notify_account_spaces_compute_changed(account_id).await;
        Ok(record)
    }

    /// Returns whether this multi-Space Deployment currently offers any billed
    /// or credit-governed hosted service (Models, Hosted Compute, paid hosted
    /// web search, default initial credit, or paused state).
    async fn has_billed_deployment_service(
        &self,
        config: &HostDeploymentConfig,
    ) -> Result<bool, HostError> {
        if self.single_origin() {
            return Ok(false);
        }
        if config.managed_models_paused
            || config.hosted_compute_rate_micro_usd_per_hour > 0
            || config.hosted_compute_paused
            || config.default_initial_credit_micro_usd > 0
        {
            return Ok(true);
        }
        if config.web_search.as_ref().is_some_and(|ws| {
            ws.mode != WebSearchMode::Off && ws.price_per_1k_micro_usd.unwrap_or(0) > 0
        }) {
            return Ok(true);
        }
        Ok(self
            .store
            .list_host_models(None)
            .await?
            .into_iter()
            .any(|model| model.published && model.pricing.is_some()))
    }

    /// Returns whether the signed-in Account should see the self-service
    /// Console Billing page (multi-Space Hosted with hosted billing active or
    /// any prior Account credit activity).
    pub async fn account_billing_visible(&self, account: &HostAccount) -> bool {
        if self.single_origin() {
            return false;
        }
        let Ok(config) = self.store.deployment_config().await else {
            return false;
        };
        if self
            .store
            .account_credit(account.id)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return true;
        }
        self.has_billed_deployment_service(&config)
            .await
            .unwrap_or(false)
    }

    /// Returns the signed-in Account's self-service billing overview: credit
    /// balance, immutable grant ledger, and cross-Space Deployment usage.
    pub async fn account_billing_overview(
        &self,
        account: &HostAccount,
        period: UsagePeriod,
    ) -> Result<AccountBillingOverview, HostingError> {
        if self.single_origin() {
            return Err(HostingError::NotFound(
                "Credit billing is unavailable on a single-Space Deployment",
            ));
        }
        let config = self.store.deployment_config().await?;
        let credit = self.account_credit_summary_for(account.id, &config).await?;
        let grants = self.store.list_account_credit_grants(account.id).await?;
        let now = Timestamp::now();
        let since = period_start_micros(period, now);
        let model = self
            .store
            .deployment_model_usage_aggregate(since, None, Some(account.id))
            .await?;
        let compute = self
            .store
            .deployment_compute_usage_aggregate(since, None, Some(account.id))
            .await?;
        let space_ids: HashSet<Id> = model
            .spaces
            .iter()
            .map(|row| row.space_id)
            .chain(compute.spaces.iter().map(|row| row.space_id))
            .collect();
        let mut spaces: HashMap<Id, SpaceUsageMetadata> = HashMap::with_capacity(space_ids.len());
        for space_id in space_ids {
            if let Some(space) = self.store.space(space_id).await? {
                let host = self.space_host_of(&space);
                spaces.insert(
                    space.id,
                    SpaceUsageMetadata {
                        name: space.name,
                        address: space.address,
                        host,
                    },
                );
            }
        }
        let providers: HashMap<Id, String> = self
            .store
            .list_host_providers()
            .await?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        let usage = assemble_account_usage(period, &model, &compute, &spaces, &providers);
        Ok(AccountBillingOverview {
            credit,
            compute_supported: true,
            compute_rate_micro_usd_per_hour: config.hosted_compute_rate_micro_usd_per_hour,
            compute_paused: config.hosted_compute_paused,
            grants,
            usage,
        })
    }

    /// Returns Deployment hosted usage analytics across Accounts and Spaces (Operator only).
    ///
    /// `kind` selects Model calls, Hosted Compute slices, or both. The result
    /// contains only Deployment metrics — never Space/Personal spend or chat
    /// content.
    pub async fn admin_deployment_usage(
        &self,
        operator: &HostAccount,
        period: UsagePeriod,
        space_filter: Option<Id>,
        account_filter: Option<Id>,
        kind: UsageKindFilter,
    ) -> Result<AdminUsageSummary, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Deployment usage")
            .await?;
        let now = Timestamp::now();
        let since = period_start_micros(period, now);
        let model = if kind.includes_model() {
            Some(
                self.store
                    .deployment_model_usage_aggregate(since, space_filter, account_filter)
                    .await?,
            )
        } else {
            None
        };
        let compute = if kind.includes_compute() {
            Some(
                self.store
                    .deployment_compute_usage_aggregate(since, space_filter, account_filter)
                    .await?,
            )
        } else {
            None
        };
        let spaces: HashMap<Id, SpaceUsageMetadata> = self
            .store
            .all_space_rows()
            .await?
            .into_iter()
            .map(|s| {
                let host = self.space_host_of(&s);
                (
                    s.id,
                    SpaceUsageMetadata {
                        name: s.name,
                        address: s.address,
                        host,
                    },
                )
            })
            .collect();
        let accounts: HashMap<Id, HostAccount> = self
            .store
            .all_accounts()
            .await?
            .into_iter()
            .map(|account| (account.id, account))
            .collect();
        let credits: HashMap<Id, HostAccountCreditRecord> = self
            .store
            .list_account_credits()
            .await?
            .into_iter()
            .map(|c| (c.account_id, c))
            .collect();
        let providers: HashMap<Id, String> = self
            .store
            .list_host_providers()
            .await?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();

        Ok(assemble_deployment_usage(
            period,
            kind,
            model.as_ref(),
            compute.as_ref(),
            &accounts,
            &spaces,
            &credits,
            &providers,
        ))
    }

    async fn account_credit_summary_for(
        &self,
        account_id: Id,
        config: &HostDeploymentConfig,
    ) -> Result<Option<AccountCreditSummary>, HostError> {
        let credit = self.store.account_credit(account_id).await?;
        if credit.is_none() && !self.has_billed_deployment_service(config).await? {
            return Ok(None);
        }
        let record = credit.unwrap_or(HostAccountCreditRecord {
            account_id,
            ..HostAccountCreditRecord::default()
        });
        Ok(Some(credit_summary(
            &record,
            config,
            self.billing_support_url.as_deref(),
        )))
    }
}

/// Space display metadata joined onto Deployment usage reports.
struct SpaceUsageMetadata {
    name: String,
    address: String,
    host: String,
}

fn assemble_account_usage(
    period: UsagePeriod,
    model: &HostModelUsageAggregate,
    compute: &HostComputeUsageAggregate,
    spaces: &HashMap<Id, SpaceUsageMetadata>,
    providers: &HashMap<Id, String>,
) -> AccountUsageSummary {
    let mut daily_map: BTreeMap<String, AdminDailyUsage> = BTreeMap::new();
    for point in &model.daily {
        let day = daily_map
            .entry(point.day.clone())
            .or_insert_with(|| AdminDailyUsage {
                day: point.day.clone(),
                cost_micro_usd: 0,
                compute_cost_micro_usd: 0,
                compute_seconds: 0,
                tokens: 0,
                calls: 0,
            });
        day.cost_micro_usd = day.cost_micro_usd.saturating_add(point.cost_micro_usd);
        day.tokens = day.tokens.saturating_add(point.tokens);
        day.calls = day.calls.saturating_add(point.calls);
    }
    for point in &compute.daily {
        let day = daily_map
            .entry(point.day.clone())
            .or_insert_with(|| AdminDailyUsage {
                day: point.day.clone(),
                cost_micro_usd: 0,
                compute_cost_micro_usd: 0,
                compute_seconds: 0,
                tokens: 0,
                calls: 0,
            });
        day.compute_cost_micro_usd = day
            .compute_cost_micro_usd
            .saturating_add(point.cost_micro_usd);
        day.compute_seconds = day.compute_seconds.saturating_add(point.seconds);
        day.cost_micro_usd = day.cost_micro_usd.saturating_add(point.cost_micro_usd);
    }

    let mut space_map: HashMap<Id, (u64, Usage, u64, u64, u64)> = HashMap::new();
    for space in &model.spaces {
        let entry = space_map.entry(space.space_id).or_default();
        entry.0 = space.calls;
        entry.1 = space.usage;
        entry.2 = space.cost_micro_usd;
    }
    for space in &compute.spaces {
        let entry = space_map.entry(space.space_id).or_default();
        entry.3 = space.cost_micro_usd;
        entry.4 = space.seconds;
    }
    let mut by_space: Vec<AccountSpaceUsageRow> = space_map
        .into_iter()
        .map(
            |(space_id, (calls, usage, model_cost, compute_cost, compute_seconds))| {
                let (space_name, space_address, space_host) = spaces
                    .get(&space_id)
                    .map(|meta| {
                        (
                            meta.name.clone(),
                            meta.address.clone(),
                            Some(meta.host.clone()),
                        )
                    })
                    .unwrap_or_else(|| ("Deleted Space".to_owned(), String::new(), None));
                AccountSpaceUsageRow {
                    space_id,
                    space_name,
                    space_address,
                    space_host,
                    calls,
                    usage,
                    cost_micro_usd: model_cost.saturating_add(compute_cost),
                    compute_cost_micro_usd: compute_cost,
                    compute_seconds,
                }
            },
        )
        .collect();
    by_space.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

    let mut by_model: Vec<AdminModelUsageRow> = model
        .models
        .iter()
        .map(|group| AdminModelUsageRow {
            provider_id: group.provider_id,
            provider_name: providers
                .get(&group.provider_id)
                .cloned()
                .unwrap_or_else(|| "Deployment".to_owned()),
            model_name: group.model_name.clone(),
            calls: group.calls,
            usage: group.usage,
            cost_micro_usd: group.cost_micro_usd,
            cache_savings_micro_usd: group.cache_savings_micro_usd,
        })
        .collect();
    by_model.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

    AccountUsageSummary {
        period,
        total_cost_micro_usd: model.cost_micro_usd.saturating_add(compute.cost_micro_usd),
        model_cost_micro_usd: model.cost_micro_usd,
        compute_cost_micro_usd: compute.cost_micro_usd,
        compute_seconds: compute.seconds,
        compute_sessions: compute.sessions,
        cache_savings_micro_usd: model.cache_savings_micro_usd,
        usage: model.usage,
        calls: model.calls,
        daily: daily_map.into_values().collect(),
        by_space,
        by_model,
    }
}

/// Assembles the Operator's Deployment usage summary from pre-aggregated model
/// and compute rollups, merging daily, per-Account, and per-Space series and
/// computing active remaining credit exposure across non-disabled Accounts.
#[allow(clippy::too_many_arguments)]
fn assemble_deployment_usage(
    period: UsagePeriod,
    kind: UsageKindFilter,
    model: Option<&HostModelUsageAggregate>,
    compute: Option<&HostComputeUsageAggregate>,
    accounts: &HashMap<Id, HostAccount>,
    spaces: &HashMap<Id, SpaceUsageMetadata>,
    credits: &HashMap<Id, HostAccountCreditRecord>,
    providers: &HashMap<Id, String>,
) -> AdminUsageSummary {
    let active_remaining_exposure_micro_usd: u64 = credits
        .values()
        .filter(|c| {
            accounts
                .get(&c.account_id)
                .is_some_and(|account| account.status != "disabled")
        })
        .map(|c| c.granted_micro_usd.saturating_sub(c.spent_micro_usd))
        .fold(0u64, u64::saturating_add);

    let calls = model.map_or(0, |model| model.calls);
    let model_cost = model.map_or(0, |model| model.cost_micro_usd);
    let cache_savings = model.map_or(0, |model| model.cache_savings_micro_usd);
    let total_usage = model.map_or_else(Usage::default, |model| model.usage);
    let compute_cost = compute.map_or(0, |compute| compute.cost_micro_usd);
    let compute_seconds = compute.map_or(0, |compute| compute.seconds);
    let compute_sessions = compute.map_or(0, |compute| compute.sessions);

    let mut daily_map: BTreeMap<String, AdminDailyUsage> = BTreeMap::new();
    if let Some(model) = model {
        for point in &model.daily {
            let day = daily_map
                .entry(point.day.clone())
                .or_insert_with(|| AdminDailyUsage {
                    day: point.day.clone(),
                    cost_micro_usd: 0,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: 0,
                    calls: 0,
                });
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(point.cost_micro_usd);
            day.tokens = day.tokens.saturating_add(point.tokens);
            day.calls = day.calls.saturating_add(point.calls);
        }
    }
    if let Some(compute) = compute {
        for point in &compute.daily {
            let day = daily_map
                .entry(point.day.clone())
                .or_insert_with(|| AdminDailyUsage {
                    day: point.day.clone(),
                    cost_micro_usd: 0,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: 0,
                    calls: 0,
                });
            day.compute_cost_micro_usd = day
                .compute_cost_micro_usd
                .saturating_add(point.cost_micro_usd);
            day.compute_seconds = day.compute_seconds.saturating_add(point.seconds);
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(point.cost_micro_usd);
        }
    }

    let mut account_map: HashMap<Id, (u64, Usage, u64, u64, u64)> = HashMap::new();
    if let Some(model) = model {
        for acct in &model.accounts {
            let entry = account_map.entry(acct.account_id).or_default();
            entry.0 = acct.calls;
            entry.1 = acct.usage;
            entry.2 = acct.cost_micro_usd;
        }
    }
    if let Some(compute) = compute {
        for acct in &compute.accounts {
            let entry = account_map.entry(acct.account_id).or_default();
            entry.3 = acct.cost_micro_usd;
            entry.4 = acct.seconds;
        }
    }
    let mut by_account: Vec<AdminAccountUsageRow> = account_map
        .into_iter()
        .map(
            |(account_id, (calls, usage, model_cost, compute_cost, compute_seconds))| {
                let (email, username, display_name) = accounts
                    .get(&account_id)
                    .map(|account| {
                        (
                            account.email.clone(),
                            account.username.clone(),
                            account.display_name.clone(),
                        )
                    })
                    .unwrap_or_else(|| (None, None, "Account".to_owned()));
                let remaining = credits
                    .get(&account_id)
                    .map_or(0, |c| c.granted_micro_usd.saturating_sub(c.spent_micro_usd));
                AdminAccountUsageRow {
                    account_id,
                    email,
                    username,
                    display_name,
                    calls,
                    usage,
                    cost_micro_usd: model_cost.saturating_add(compute_cost),
                    compute_cost_micro_usd: compute_cost,
                    compute_seconds,
                    remaining_micro_usd: remaining,
                }
            },
        )
        .collect();
    by_account.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

    // calls, usage, model cost, compute cost, compute seconds per Space.
    let mut space_map: HashMap<Id, (u64, Usage, u64, u64, u64)> = HashMap::new();
    if let Some(model) = model {
        for space in &model.spaces {
            let entry = space_map.entry(space.space_id).or_default();
            entry.0 = space.calls;
            entry.1 = space.usage;
            entry.2 = space.cost_micro_usd;
        }
    }
    if let Some(compute) = compute {
        for space in &compute.spaces {
            let entry = space_map.entry(space.space_id).or_default();
            entry.3 = space.cost_micro_usd;
            entry.4 = space.seconds;
        }
    }
    let mut by_space: Vec<AdminSpaceUsageRow> = space_map
        .into_iter()
        .map(
            |(space_id, (calls, usage, model_cost, compute_cost, compute_seconds))| {
                let (space_name, space_address, space_host) = spaces
                    .get(&space_id)
                    .map(|meta| {
                        (
                            meta.name.clone(),
                            meta.address.clone(),
                            Some(meta.host.clone()),
                        )
                    })
                    .unwrap_or_else(|| ("Deleted Space".to_owned(), String::new(), None));
                AdminSpaceUsageRow {
                    space_id,
                    space_name,
                    space_address,
                    space_host,
                    calls,
                    usage,
                    cost_micro_usd: model_cost.saturating_add(compute_cost),
                    compute_cost_micro_usd: compute_cost,
                    compute_seconds,
                }
            },
        )
        .collect();
    by_space.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

    let mut by_computer: Vec<AdminComputerUsageRow> = compute
        .map(|compute| {
            compute
                .computers
                .iter()
                .map(|computer| AdminComputerUsageRow {
                    space_id: computer.space_id,
                    computer_id: computer.computer_id,
                    sessions: computer.sessions,
                    seconds: computer.seconds,
                    cost_micro_usd: computer.cost_micro_usd,
                })
                .collect()
        })
        .unwrap_or_default();
    by_computer.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

    let mut by_model: Vec<AdminModelUsageRow> = model
        .map(|model| {
            model
                .models
                .iter()
                .map(|group| AdminModelUsageRow {
                    provider_id: group.provider_id,
                    provider_name: providers
                        .get(&group.provider_id)
                        .cloned()
                        .unwrap_or_else(|| "Deployment".to_owned()),
                    model_name: group.model_name.clone(),
                    calls: group.calls,
                    usage: group.usage,
                    cost_micro_usd: group.cost_micro_usd,
                    cache_savings_micro_usd: group.cache_savings_micro_usd,
                })
                .collect()
        })
        .unwrap_or_default();
    by_model.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

    AdminUsageSummary {
        period,
        kind,
        total_cost_micro_usd: model_cost.saturating_add(compute_cost),
        model_cost_micro_usd: model_cost,
        compute_cost_micro_usd: compute_cost,
        compute_seconds,
        compute_sessions,
        cache_savings_micro_usd: cache_savings,
        active_remaining_exposure_micro_usd,
        usage: total_usage,
        calls,
        daily: daily_map.into_values().collect(),
        by_account,
        by_space,
        by_computer,
        by_model,
    }
}

/// Builds an `AccountCreditSummary` that keeps Model and Hosted Compute spend apart.
fn credit_summary(
    record: &HostAccountCreditRecord,
    config: &HostDeploymentConfig,
    billing_support_url: Option<&str>,
) -> AccountCreditSummary {
    let mut summary = build_credit_summary_with_compute(
        record.granted_micro_usd,
        record.spent_micro_usd,
        record.compute_spent_micro_usd,
        record.suspended,
        config.managed_models_paused,
    );
    summary.billing_support_url = billing_support_url.map(str::to_owned);
    summary
}

/// Returns whether an explicitly patched rate changes the effective rate.
fn explicit_rate_changes(effective_rate: u64, explicit_rate: Option<u64>) -> bool {
    explicit_rate.is_some_and(|rate| rate != effective_rate)
}

impl ControlPlane {
    /// Reads one Account's current Deployment credit balance for the delegated
    /// seam, identifying the Account via its pairwise delegated `subject` inside
    /// `space_id`.
    pub async fn delegated_account_credit(
        &self,
        space_id: Id,
        subject: Option<&str>,
    ) -> Result<Option<AccountCreditSummary>, String> {
        let config = self
            .store
            .deployment_config()
            .await
            .map_err(|error| error.to_string())?;
        // A global Deployment Model pause stops even Free ($0) Deployment Models
        // regardless of whether the caller supplied a resolvable subject.
        let paused_fallback = || {
            config.managed_models_paused.then(|| {
                credit_summary(
                    &HostAccountCreditRecord::default(),
                    &config,
                    self.billing_support_url.as_deref(),
                )
            })
        };
        let Some(subject) = subject else {
            return Ok(paused_fallback());
        };
        let Some(account_id) = self
            .resolve_active_member_account(space_id, subject)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(paused_fallback());
        };
        self.account_credit_summary_for(account_id, &config)
            .await
            .map_err(|error| error.to_string())
    }

    /// Reads this Space's effective Hosted Compute rate and global pause state.
    pub async fn delegated_compute_policy(&self, _space_id: Id) -> Result<ComputePolicy, String> {
        self.effective_deployment_config()
            .await
            .map(|config| ComputePolicy {
                rate_micro_usd_per_hour: config.hosted_compute_rate_micro_usd_per_hour,
                paused: config.hosted_compute_paused,
            })
            .map_err(|error| error.to_string())
    }

    /// Atomically checks or reserves Deployment credit in the Account-wide
    /// in-process reservation pool for the Account identified by
    /// `(space_id, subject)`.
    pub async fn delegated_check_or_reserve_credit(
        &self,
        space_id: Id,
        subject: Option<&str>,
        budget: neha::billing::DeploymentBudget,
        reserve_micro_usd: Option<u64>,
    ) -> Result<Option<neha::billing::ReservationGuard>, neha::billing::QuotaRefusal> {
        let Some(subject) = subject else {
            return Err(neha::billing::QuotaRefusal::AccountCreditExhausted {
                granted_micro_usd: budget.granted_micro_usd,
                spent_micro_usd: budget.effective_spent_micro_usd,
                for_owner: true,
            });
        };
        let account_id = self
            .resolve_active_member_account(space_id, subject)
            .await
            .map_err(|error| {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.account_reservation_lookup_failed",
                    %space_id,
                    error = %error,
                    "failing closed because Control Plane Account could not be resolved for reservation"
                );
                neha::billing::QuotaRefusal::StoreUnavailable
            })?
            .ok_or(neha::billing::QuotaRefusal::AccountCreditExhausted {
                granted_micro_usd: budget.granted_micro_usd,
                spent_micro_usd: budget.effective_spent_micro_usd,
                for_owner: true,
            })?;
        self.account_reservations.check_or_reserve(
            Some(neha::billing::DeploymentBudget {
                user_id: account_id,
                ..budget
            }),
            None,
            reserve_micro_usd,
        )
    }

    /// Resolves the paying Account for a delegated debit: prefers the explicit
    /// `(space_id, subject)` Membership (including departed Members), falling
    /// back to `space.owner_account_id` only when `subject` is `None` (for
    /// anomalous or imported legacy rows lacking an `account_identities`
    /// binding, so reconciliation cannot wedge).
    async fn resolve_debit_account(
        &self,
        space_id: Id,
        subject: Option<&str>,
    ) -> Result<Option<Id>, String> {
        if let Some(subj) = subject {
            return self
                .resolve_member_account_any(space_id, subj)
                .await
                .map_err(|error| error.to_string());
        }
        tracing::warn!(
            target: "neha::billing",
            event = "billing.debit_missing_subject_owner_fallback",
            %space_id,
            "delegated debit arrived without a subject; falling back to Space Owner Account"
        );
        Ok(self
            .store
            .space(space_id)
            .await
            .map_err(|error| error.to_string())?
            .map(|space| space.owner_account_id))
    }

    /// Records one idempotent Deployment Model debit in the Control Plane ledger.
    pub async fn delegated_record_debit(&self, debit: &UsageDebit) -> Result<(), String> {
        let account_id = self
            .resolve_debit_account(debit.space_id, debit.subject.as_deref())
            .await?;
        self.store
            .record_deployment_usage(debit, account_id)
            .await
            .map(|_| ())
            .map_err(|error| match error {
                HostError::Database(e) => e.to_string(),
                other => other.to_string(),
            })
    }

    /// Records one idempotent Hosted Compute slice and returns the paying
    /// Account's balance after it.
    pub async fn delegated_record_compute_debit(
        &self,
        debit: &ComputeUsageDebit,
    ) -> Result<AccountCreditSummary, String> {
        let config = self
            .store
            .deployment_config()
            .await
            .map_err(|error| error.to_string())?;
        let account_id = self
            .resolve_debit_account(debit.space_id, debit.subject.as_deref())
            .await?;
        let record = self
            .store
            .record_host_compute_usage(debit, account_id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(credit_summary(
            &record,
            &config,
            self.billing_support_url.as_deref(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AdminAccountCreditRow, AdminCreditAdjustmentResponse, AdminCreditBalanceView,
        AdminCreditsOverview, AdminDailyUsage, AdminSpaceUsageRow, AdminUsageSummary,
        explicit_rate_changes,
    };
    use crate::store::{HostAccountCreditRecord, HostDeploymentConfig};
    use neha::id::Id;
    use neha::surface::UsagePeriod;
    use neha::usage::{Usage, UsageKindFilter};

    #[test]
    fn a_credit_adjustment_answer_encodes_account_id() {
        let account_id = Id::new();
        let record = HostAccountCreditRecord {
            account_id,
            granted_micro_usd: 10_000_000,
            spent_micro_usd: 3_000_000,
            compute_spent_micro_usd: 2_000_000,
            suspended: false,
            updated_at: 42,
        };
        let answer = AdminCreditAdjustmentResponse {
            credit: AdminCreditBalanceView::from(&record),
        };
        assert_eq!(
            serde_json::to_value(&answer).expect("a credit answer"),
            serde_json::json!({
                "credit": {
                    "account_id": account_id,
                    "granted_micro_usd": 10_000_000,
                    "spent_micro_usd": 3_000_000,
                    "compute_spent_micro_usd": 2_000_000,
                    "suspended": false,
                    "updated_at": 42,
                }
            })
        );
    }

    #[test]
    fn explicit_rate_change_detects_switching_environment_default_to_free() {
        assert!(explicit_rate_changes(60_000, Some(0)));
        assert!(!explicit_rate_changes(0, Some(0)));
        assert!(!explicit_rate_changes(60_000, None));
    }

    #[test]
    fn admin_credits_overview_wire_shape_uses_accounts() {
        let account_id = Id::new();
        let overview = AdminCreditsOverview {
            config: HostDeploymentConfig::default(),
            compute_supported: true,
            total_granted_micro_usd: 5_000_000,
            total_spent_micro_usd: 1_000_000,
            total_compute_spent_micro_usd: 250_000,
            total_compute_seconds: 120,
            active_remaining_exposure_micro_usd: 4_000_000,
            accounts: vec![AdminAccountCreditRow {
                account_id,
                email: Some("ada@example.com".to_owned()),
                username: None,
                display_name: "Ada".to_owned(),
                account_status: "active".to_owned(),
                space_count: 2,
                granted_micro_usd: 5_000_000,
                spent_micro_usd: 1_000_000,
                compute_spent_micro_usd: 250_000,
                compute_seconds: 120,
                remaining_micro_usd: 4_000_000,
                suspended: false,
                updated_at: 100,
            }],
        };
        let encoded = serde_json::to_value(&overview).unwrap();
        assert_eq!(
            encoded["accounts"][0]["account_id"],
            serde_json::json!(account_id)
        );
        assert!(encoded.get("deleted_frozen_remaining_micro_usd").is_none());
    }

    #[test]
    fn admin_usage_summary_includes_by_account_and_by_space() {
        let summary = AdminUsageSummary {
            period: UsagePeriod::Month,
            kind: UsageKindFilter::All,
            total_cost_micro_usd: 100,
            model_cost_micro_usd: 60,
            compute_cost_micro_usd: 40,
            compute_seconds: 60,
            compute_sessions: 1,
            cache_savings_micro_usd: 0,
            active_remaining_exposure_micro_usd: 900,
            usage: Usage::default(),
            calls: 1,
            daily: vec![AdminDailyUsage {
                day: "2026-12-25".to_owned(),
                cost_micro_usd: 100,
                compute_cost_micro_usd: 40,
                compute_seconds: 60,
                tokens: 10,
                calls: 1,
            }],
            by_account: vec![],
            by_space: vec![AdminSpaceUsageRow {
                space_id: Id::new(),
                space_name: "Work".to_owned(),
                space_address: "work".to_owned(),
                space_host: None,
                calls: 1,
                usage: Usage::default(),
                cost_micro_usd: 100,
                compute_cost_micro_usd: 40,
                compute_seconds: 60,
            }],
            by_computer: vec![],
            by_model: vec![],
        };
        let encoded = serde_json::to_value(&summary).unwrap();
        assert!(encoded["by_account"].is_array());
        assert!(encoded["by_space"][0].get("remaining_micro_usd").is_none());
    }

    #[test]
    fn assemble_deployment_usage_merges_daily_sorts_accounts_and_excludes_disabled_or_orphaned() {
        use std::collections::HashMap;

        use super::HostAccount;
        use crate::store::{
            HostAccountModelUsage, HostComputeAccountUsage, HostComputeDayUsage,
            HostComputeSpaceUsage, HostComputeUsageAggregate, HostModelDayUsage,
            HostModelUsageAggregate, HostSpaceModelUsage,
        };

        let active_a = Id::new();
        let active_b = Id::new();
        let disabled = Id::new();
        let orphaned = Id::new();
        let space_a = Id::new();

        let make_account = |id: Id, name: &str, status: &str| HostAccount {
            id,
            email: Some(format!("{name}@example.test")),
            username: None,
            email_verified: true,
            display_name: name.to_owned(),
            is_operator: false,
            space_quota: 1,
            status: status.to_owned(),
            created_at: 0,
        };
        let accounts: HashMap<Id, HostAccount> = [
            (active_a, make_account(active_a, "alice", "active")),
            (active_b, make_account(active_b, "bob", "active")),
            (disabled, make_account(disabled, "disabled", "disabled")),
        ]
        .into_iter()
        .collect();
        let credits: HashMap<Id, HostAccountCreditRecord> = [
            (
                active_a,
                HostAccountCreditRecord {
                    account_id: active_a,
                    granted_micro_usd: 1_000,
                    spent_micro_usd: 250,
                    ..HostAccountCreditRecord::default()
                },
            ),
            (
                active_b,
                HostAccountCreditRecord {
                    account_id: active_b,
                    granted_micro_usd: 500,
                    spent_micro_usd: 100,
                    ..HostAccountCreditRecord::default()
                },
            ),
            (
                disabled,
                HostAccountCreditRecord {
                    account_id: disabled,
                    granted_micro_usd: 9_000,
                    spent_micro_usd: 0,
                    ..HostAccountCreditRecord::default()
                },
            ),
            (
                orphaned,
                HostAccountCreditRecord {
                    account_id: orphaned,
                    granted_micro_usd: 7_000,
                    spent_micro_usd: 0,
                    ..HostAccountCreditRecord::default()
                },
            ),
        ]
        .into_iter()
        .collect();
        let spaces: HashMap<Id, super::SpaceUsageMetadata> = [(
            space_a,
            super::SpaceUsageMetadata {
                name: "Studio".to_owned(),
                address: "studio".to_owned(),
                host: "studio.example.test".to_owned(),
            },
        )]
        .into_iter()
        .collect();

        let model = HostModelUsageAggregate {
            calls: 3,
            cost_micro_usd: 150,
            daily: vec![HostModelDayUsage {
                day: "2026-12-25".to_owned(),
                calls: 3,
                tokens: 50,
                cost_micro_usd: 150,
            }],
            accounts: vec![
                HostAccountModelUsage {
                    account_id: active_a,
                    calls: 1,
                    usage: Usage::default(),
                    cost_micro_usd: 50,
                },
                HostAccountModelUsage {
                    account_id: active_b,
                    calls: 2,
                    usage: Usage::default(),
                    cost_micro_usd: 100,
                },
            ],
            spaces: vec![HostSpaceModelUsage {
                space_id: space_a,
                calls: 3,
                usage: Usage::default(),
                cost_micro_usd: 150,
            }],
            ..HostModelUsageAggregate::default()
        };
        let compute = HostComputeUsageAggregate {
            cost_micro_usd: 200,
            seconds: 120,
            sessions: 1,
            daily: vec![HostComputeDayUsage {
                day: "2026-12-25".to_owned(),
                seconds: 120,
                cost_micro_usd: 200,
            }],
            accounts: vec![HostComputeAccountUsage {
                account_id: active_a,
                seconds: 120,
                sessions: 1,
                cost_micro_usd: 200,
            }],
            spaces: vec![HostComputeSpaceUsage {
                space_id: space_a,
                sessions: 1,
                seconds: 120,
                cost_micro_usd: 200,
            }],
            computers: vec![],
        };

        let summary = super::assemble_deployment_usage(
            UsagePeriod::Month,
            UsageKindFilter::All,
            Some(&model),
            Some(&compute),
            &accounts,
            &spaces,
            &credits,
            &HashMap::new(),
        );
        // Exposure sums ONLY non-disabled Accounts present in `accounts`: (1000-250) + (500-100) = 1150.
        assert_eq!(summary.active_remaining_exposure_micro_usd, 1_150);
        assert_eq!(summary.total_cost_micro_usd, 350);
        assert_eq!(summary.daily.len(), 1);
        assert_eq!(summary.daily[0].cost_micro_usd, 350);
        assert_eq!(summary.daily[0].compute_cost_micro_usd, 200);
        // Active A spent 50 + 200 = 250 > Active B's 100, so A sorts first.
        assert_eq!(summary.by_account.len(), 2);
        assert_eq!(summary.by_account[0].account_id, active_a);
        assert_eq!(summary.by_account[0].cost_micro_usd, 250);
        assert_eq!(summary.by_account[0].remaining_micro_usd, 750);
        assert_eq!(summary.by_account[1].account_id, active_b);
        assert_eq!(summary.by_account[1].cost_micro_usd, 100);
    }
}
