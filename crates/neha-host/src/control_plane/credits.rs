//! Control Plane Account credit pools, grant/revoke audit operations,
//! self-service Account billing views, Host Deployment usage analytics, and
//! the Space-facing credit seam.

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::surface::{AccountCreditSummary, UsagePeriod};
use neha::time::Timestamp;
use neha::usage::{ComputePolicy, Usage, UsageKindFilter};

use super::seam::{ComputeUsageDebit, UsageDebit};
use neha_record::billing::{build_credit_summary_with_compute, period_start_micros};

use super::store::{
    HostAccountCreditRecord, HostComputeUsageAggregate, HostDeploymentConfig, HostError,
    HostModelUsageAggregate,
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
    /// Reads the Deployment billing configuration (including Hosted Compute
    /// rate and pause state) for an Operator.
    pub async fn admin_billing_config(
        &self,
        operator: &HostAccount,
    ) -> Result<HostDeploymentConfig, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Deployment billing")
            .await?;
        Ok(self.store.deployment_config().await?)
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
    ) -> Result<HostDeploymentConfig, HostingError> {
        self.require_fresh_operator(operator, "only an Operator manages Deployment billing")
            .await?;
        let compute_only = patch.managed_models_paused.is_none()
            && patch.default_initial_credit_micro_usd.is_none()
            && patch.default_model_id.is_none();
        if !compute_only {
            self.reject_single_origin_mutation()?;
        }
        let mut config = self.store.deployment_config().await?;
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
        config.updated_at = Timestamp::now().as_microseconds();
        self.store.set_deployment_config(&config).await?;
        if compute_policy_changed && let Ok(control) = self.space_control() {
            let space_ids: Vec<Id> = self
                .store
                .all_space_rows()
                .await?
                .into_iter()
                .filter(|space| space.deleted_at.is_none() && space.status != "deleted")
                .map(|space| space.id)
                .collect();
            control.notify_compute_policy_changed(&space_ids).await;
        }
        Ok(self.store.deployment_config().await?)
    }

    /// Lists all Accounts and their Deployment credit balances with committed exposure totals.
    pub async fn admin_list_account_credits(
        &self,
        operator: &HostAccount,
    ) -> Result<AdminCreditsOverview, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Account credits")
            .await?;
        let config = self.store.deployment_config().await?;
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
        if config.managed_models_paused
            || config.hosted_compute_rate_micro_usd_per_hour > 0
            || config.hosted_compute_paused
            || config.default_initial_credit_micro_usd > 0
        {
            return true;
        }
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
        self.store
            .list_host_models(None)
            .await
            .ok()
            .is_some_and(|models| {
                models
                    .into_iter()
                    .any(|model| model.published && model.pricing.is_some())
            })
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
                "Deployment credit billing is unavailable on a single-Space Deployment",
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
        let hosted_compute_configured = !self.single_origin()
            && (config.hosted_compute_rate_micro_usd_per_hour > 0 || config.hosted_compute_paused);
        if credit.is_none() && !config.managed_models_paused && !hosted_compute_configured {
            let has_published = self
                .store
                .list_host_models(None)
                .await?
                .into_iter()
                .any(|model| model.published && model.pricing.is_some());
            if !has_published {
                return Ok(None);
            }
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
                .is_none_or(|account| account.status != "disabled")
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
        let Some(subject) = subject else {
            return Ok(None);
        };
        let Some(account_id) = self
            .resolve_active_member_account(space_id, subject)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        self.account_credit_summary_for(account_id, &config)
            .await
            .map_err(|error| error.to_string())
    }

    /// Reads this Space's effective Hosted Compute rate and global pause state.
    pub async fn delegated_compute_policy(&self, _space_id: Id) -> Result<ComputePolicy, String> {
        self.store
            .deployment_config()
            .await
            .map(|config| ComputePolicy {
                rate_micro_usd_per_hour: config.hosted_compute_rate_micro_usd_per_hour,
                paused: config.hosted_compute_paused,
            })
            .map_err(|error| error.to_string())
    }

    /// Resolves the paying Account for a delegated debit: prefers the explicit
    /// `(space_id, subject)` Membership (including departed Members), falling
    /// back to `space.owner_account_id` only when an N-1 Space pod omitted `subject`.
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
}
