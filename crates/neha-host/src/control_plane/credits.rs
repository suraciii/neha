//! Control Plane Space credit pools, grant/revoke audit operations, Host
//! Deployment usage analytics, and the Space-facing credit seam (DP7).

use std::collections::{BTreeMap, HashMap};

use neha::id::Id;
use neha::surface::{SpaceCreditSummary, UsagePeriod};
use neha::time::Timestamp;
use neha::usage::{ComputePolicy, Usage, UsageKindFilter};

use super::seam::{ComputeUsageDebit, UsageDebit};
use neha_record::billing::{build_credit_summary_with_compute, period_start_micros};

use super::store::{
    HostComputeUsageAggregate, HostDeploymentConfig, HostError, HostModelUsageAggregate,
    HostSpaceCreditRecord,
};
use super::{ControlPlane, HostAccount, HostingError};

/// Largest Hosted Compute hourly rate an Operator may configure ($1000/hr).
///
/// The rate is an integer micro-USD value, so this only guards against an
/// obvious input mistake (for example an extra order of magnitude) rather than
/// expressing a business cap.
const MAX_HOSTED_COMPUTE_RATE_MICRO_USD_PER_HOUR: u64 = 1_000_000_000;

pub use neha_host_api::credits::{
    AdminBillingConfigPatch, AdminComputerUsageRow, AdminCreditAdjustmentResponse,
    AdminCreditBalanceView, AdminCreditsOverview, AdminDailyUsage, AdminModelUsageRow,
    AdminSpaceCreditDetail, AdminSpaceCreditRow, AdminSpaceUsageRow, AdminUsageSummary,
};

impl From<&HostSpaceCreditRecord> for AdminCreditBalanceView {
    fn from(record: &HostSpaceCreditRecord) -> Self {
        Self {
            space_id: record.space_id,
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
        // The read applies the environment default to an unconfigured rate, so
        // this is the effective rate before the patch. An explicit $0 must be
        // compared against it: a deployment default that priced the Computers
        // changes when the Operator turns them Free.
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
            // A price or pause change alters admission for every running Space,
            // so wake each live worker manager instead of waiting for its next slice.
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
        // Answer with the effective policy, including an environment default.
        Ok(self.store.deployment_config().await?)
    }

    /// Lists all Spaces and their Deployment credit balances with committed exposure totals.
    pub async fn admin_list_space_credits(
        &self,
        operator: &HostAccount,
    ) -> Result<AdminCreditsOverview, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Space credits")
            .await?;
        let config = self.store.deployment_config().await?;
        let spaces = self.store.all_space_rows().await?;
        let owner_ids: Vec<Id> = spaces.iter().map(|space| space.owner_account_id).collect();
        let accounts = self.store.account_labels_by_ids(&owner_ids).await?;
        let credits: HashMap<Id, HostSpaceCreditRecord> = self
            .store
            .list_space_credits()
            .await?
            .into_iter()
            .map(|c| (c.space_id, c))
            .collect();
        // One grouped aggregate serves both the per-Space column and the total;
        // the full slice history never enters memory.
        let compute_seconds_by_space: HashMap<Id, u64> = self
            .store
            .list_host_compute_seconds(None)
            .await?
            .into_iter()
            .collect();
        let total_compute_seconds = compute_seconds_by_space
            .values()
            .fold(0u64, |total, seconds| total.saturating_add(*seconds));

        let mut total_granted = 0u64;
        let mut total_spent = 0u64;
        let mut total_compute_spent = 0u64;
        let mut active_remaining = 0u64;
        let mut deleted_frozen = 0u64;
        let mut rows = Vec::with_capacity(spaces.len());

        for space in spaces {
            let credit = credits
                .get(&space.id)
                .cloned()
                .unwrap_or_else(|| HostSpaceCreditRecord {
                    space_id: space.id,
                    ..HostSpaceCreditRecord::default()
                });
            let remaining = credit
                .granted_micro_usd
                .saturating_sub(credit.spent_micro_usd);
            total_granted = total_granted.saturating_add(credit.granted_micro_usd);
            total_spent = total_spent.saturating_add(credit.spent_micro_usd);
            total_compute_spent =
                total_compute_spent.saturating_add(credit.compute_spent_micro_usd);
            if space.deleted_at.is_some() || space.status == "deleted" {
                deleted_frozen = deleted_frozen.saturating_add(remaining);
            } else {
                active_remaining = active_remaining.saturating_add(remaining);
            }
            let space_host = self.space_host_of(&space);
            rows.push(AdminSpaceCreditRow {
                space_id: space.id,
                space_name: space.name,
                space_address: space.address,
                space_host: Some(space_host),
                space_status: space.status,
                owner_email: accounts
                    .get(&space.owner_account_id)
                    .cloned()
                    .unwrap_or_default(),
                granted_micro_usd: credit.granted_micro_usd,
                spent_micro_usd: credit.spent_micro_usd,
                compute_spent_micro_usd: credit.compute_spent_micro_usd,
                compute_seconds: compute_seconds_by_space
                    .get(&space.id)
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
                .then_with(|| a.space_name.cmp(&b.space_name))
        });

        Ok(AdminCreditsOverview {
            config,
            compute_supported: !self.single_origin(),
            total_granted_micro_usd: total_granted,
            total_spent_micro_usd: total_spent,
            total_compute_spent_micro_usd: total_compute_spent,
            total_compute_seconds,
            active_remaining_exposure_micro_usd: active_remaining,
            deleted_frozen_remaining_micro_usd: deleted_frozen,
            spaces: rows,
        })
    }

    /// Returns one Space's credit balance and immutable grant/revoke audit ledger.
    pub async fn admin_space_credit_detail(
        &self,
        operator: &HostAccount,
        space_id: Id,
    ) -> Result<AdminSpaceCreditDetail, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Space credits")
            .await?;
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let owner_email = self
            .store
            .account(space.owner_account_id)
            .await?
            .and_then(|a| a.email.or(a.username))
            .unwrap_or_default();
        let credit =
            self.store
                .space_credit(space_id)
                .await?
                .unwrap_or_else(|| HostSpaceCreditRecord {
                    space_id,
                    ..HostSpaceCreditRecord::default()
                });
        let remaining = credit
            .granted_micro_usd
            .saturating_sub(credit.spent_micro_usd);
        let compute_seconds = self
            .store
            .list_host_compute_seconds(Some(space_id))
            .await?
            .into_iter()
            .map(|(_, seconds)| seconds)
            .fold(0u64, u64::saturating_add);
        let grants = self.store.list_space_credit_grants(space_id).await?;
        let space_host = self.space_host_of(&space);
        Ok(AdminSpaceCreditDetail {
            space: AdminSpaceCreditRow {
                space_id: space.id,
                space_name: space.name,
                space_address: space.address,
                space_host: Some(space_host),
                space_status: space.status,
                owner_email,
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

    /// Grants positive Deployment credit to one Space (Operator only).
    pub async fn admin_grant_space_credit(
        &self,
        operator: &HostAccount,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
    ) -> Result<HostSpaceCreditRecord, HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator grants Space credits")
            .await?;
        self.reject_single_origin_mutation()?;
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.deleted_at.is_some() || space.status == "deleted" {
            return Err(HostingError::Message(
                "cannot grant credit to a deleted Space; restore it first".to_owned(),
            ));
        }
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        let record = self
            .store
            .grant_space_credit(space_id, amount_micro_usd, note, operator.id)
            .await?;
        // A granted balance can immediately re-admit a paused Worker.
        if let Ok(control) = self.space_control() {
            control.notify_compute_policy_changed(&[space_id]).await;
        }
        Ok(record)
    }

    /// Revokes remaining Deployment credit from one Space (Operator only).
    pub async fn admin_revoke_space_credit(
        &self,
        operator: &HostAccount,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&str>,
    ) -> Result<HostSpaceCreditRecord, HostingError> {
        let operator = self
            .require_fresh_operator(operator, "only an Operator revokes Space credits")
            .await?;
        self.reject_single_origin_mutation()?;
        self.store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let note = note.map(str::trim).filter(|n| !n.is_empty());
        let record = self
            .store
            .revoke_space_credit(space_id, amount_micro_usd, note, operator.id)
            .await?;
        // A revoked balance can exhaust the Space mid-slice.
        if let Ok(control) = self.space_control() {
            control.notify_compute_policy_changed(&[space_id]).await;
        }
        Ok(record)
    }

    /// Suspends or resumes one Space's access to Deployment hosted Models (Operator only).
    pub async fn admin_set_space_credit_suspended(
        &self,
        operator: &HostAccount,
        space_id: Id,
        suspended: bool,
    ) -> Result<HostSpaceCreditRecord, HostingError> {
        self.require_fresh_operator(operator, "only an Operator suspends Space credits")
            .await?;
        self.reject_single_origin_mutation()?;
        self.store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let record = self
            .store
            .set_space_credit_suspended(space_id, suspended)
            .await?;
        // Suspending stops and resuming re-admits without waiting for the next slice.
        if let Ok(control) = self.space_control() {
            control.notify_compute_policy_changed(&[space_id]).await;
        }
        Ok(record)
    }

    /// Returns Deployment hosted usage analytics across Spaces (Operator only).
    ///
    /// `kind` selects Model calls, Hosted Compute slices, or both. The result
    /// contains only Deployment metrics — never Space/Personal spend or chat
    /// content.
    pub async fn admin_deployment_usage(
        &self,
        operator: &HostAccount,
        period: UsagePeriod,
        space_filter: Option<Id>,
        kind: UsageKindFilter,
    ) -> Result<AdminUsageSummary, HostingError> {
        self.require_fresh_operator(operator, "only an Operator views Deployment usage")
            .await?;
        let now = Timestamp::now();
        let since = period_start_micros(period, now);
        let model = if kind.includes_model() {
            Some(
                self.store
                    .deployment_model_usage_aggregate(since, space_filter)
                    .await?,
            )
        } else {
            None
        };
        let compute = if kind.includes_compute() {
            Some(
                self.store
                    .deployment_compute_usage_aggregate(since, space_filter)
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
                let deleted = s.deleted_at.is_some() || s.status == "deleted";
                let host = self.space_host_of(&s);
                (
                    s.id,
                    SpaceUsageMetadata {
                        name: s.name,
                        address: s.address,
                        host,
                        deleted,
                    },
                )
            })
            .collect();
        let credits: HashMap<Id, HostSpaceCreditRecord> = self
            .store
            .list_space_credits()
            .await?
            .into_iter()
            .map(|c| (c.space_id, c))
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
            &spaces,
            &credits,
            &providers,
        ))
    }
}

/// Space display and lifecycle metadata joined onto Deployment usage reports.
struct SpaceUsageMetadata {
    name: String,
    address: String,
    host: String,
    deleted: bool,
}

/// Assembles the Operator's Deployment usage summary from pre-aggregated model
/// and compute rollups, merging daily and per-Space series and computing active
/// credit exposure while excluding deleted Spaces.
fn assemble_deployment_usage(
    period: UsagePeriod,
    kind: UsageKindFilter,
    model: Option<&HostModelUsageAggregate>,
    compute: Option<&HostComputeUsageAggregate>,
    spaces: &HashMap<Id, SpaceUsageMetadata>,
    credits: &HashMap<Id, HostSpaceCreditRecord>,
    providers: &HashMap<Id, String>,
) -> AdminUsageSummary {
    let active_remaining_exposure_micro_usd: u64 = credits
        .values()
        .filter(|c| spaces.get(&c.space_id).is_some_and(|meta| !meta.deleted))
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
            // The day's total covers both families, matching the summary total
            // and the Space-level `DailyUsagePoint`.
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(point.cost_micro_usd);
        }
    }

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
                let remaining = credits
                    .get(&space_id)
                    .map_or(0, |c| c.granted_micro_usd.saturating_sub(c.spent_micro_usd));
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
                    remaining_micro_usd: remaining,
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
        by_space,
        by_computer,
        by_model,
    }
}

/// Builds a `SpaceCreditSummary` that keeps Model and Hosted Compute spend apart.
fn credit_summary(
    record: &HostSpaceCreditRecord,
    config: &HostDeploymentConfig,
    billing_support_url: Option<&str>,
) -> SpaceCreditSummary {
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
///
/// `effective_rate` is the environment-merged read, so an Operator's explicit
/// `$0` is a change when the deployment default priced the Computers.
fn explicit_rate_changes(effective_rate: u64, explicit_rate: Option<u64>) -> bool {
    explicit_rate.is_some_and(|rate| rate != effective_rate)
}

impl ControlPlane {
    /// Reads this Space's current Deployment credit balance for the delegated seam.
    pub async fn delegated_space_credit(
        &self,
        space_id: Id,
    ) -> Result<Option<SpaceCreditSummary>, String> {
        let config = self
            .store
            .deployment_config()
            .await
            .map_err(|error| error.to_string())?;
        let credit = self
            .store
            .space_credit(space_id)
            .await
            .map_err(|error| error.to_string())?;
        // A single-Space deployment has no Deployment credit balance: its
        // Operator is the Space Owner, so a priced Computer must not
        // fabricate a zero balance that would render as an exhausted pool.
        let hosted_compute_configured = !self.single_origin()
            && (config.hosted_compute_rate_micro_usd_per_hour > 0 || config.hosted_compute_paused);
        if credit.is_none() && !config.managed_models_paused && !hosted_compute_configured {
            let has_published = self
                .store
                .list_host_models(None)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .any(|model| model.published && model.pricing.is_some());
            if !has_published {
                return Ok(None);
            }
        }
        let record = credit.unwrap_or(HostSpaceCreditRecord {
            space_id,
            ..HostSpaceCreditRecord::default()
        });
        Ok(Some(credit_summary(
            &record,
            &config,
            self.billing_support_url.as_deref(),
        )))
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

    /// Records one idempotent Deployment Model debit in the Control Plane ledger.
    pub async fn delegated_record_debit(&self, debit: &UsageDebit) -> Result<(), String> {
        self.store
            .record_deployment_usage(debit)
            .await
            .map(|_| ())
            .map_err(|error| match error {
                HostError::Database(e) => e.to_string(),
                other => other.to_string(),
            })
    }

    /// Records one idempotent Hosted Compute slice and returns the balance after it.
    pub async fn delegated_record_compute_debit(
        &self,
        debit: &ComputeUsageDebit,
    ) -> Result<SpaceCreditSummary, String> {
        let config = self
            .store
            .deployment_config()
            .await
            .map_err(|error| error.to_string())?;
        let record = self
            .store
            .record_host_compute_usage(debit)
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
        AdminCreditAdjustmentResponse, AdminCreditBalanceView, AdminCreditsOverview,
        AdminDailyUsage, AdminSpaceCreditRow, AdminSpaceUsageRow, AdminUsageSummary,
        explicit_rate_changes,
    };
    use crate::store::{HostDeploymentConfig, HostSpaceCreditRecord};
    use neha::id::Id;
    use neha::surface::UsagePeriod;
    use neha::usage::{Usage, UsageKindFilter};

    #[test]
    fn a_credit_adjustment_answer_keeps_the_previous_json_shape() {
        let space_id = Id::new();
        let record = HostSpaceCreditRecord {
            space_id,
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
                    "space_id": space_id,
                    "granted_micro_usd": 10_000_000,
                    "spent_micro_usd": 3_000_000,
                    "compute_spent_micro_usd": 2_000_000,
                    "suspended": false,
                    "updated_at": 42,
                }
            })
        );
        let decoded: AdminCreditAdjustmentResponse = serde_json::from_value(serde_json::json!({
            "credit": {
                "space_id": space_id,
                "granted_micro_usd": 10_000_000,
                "spent_micro_usd": 3_000_000,
                "compute_spent_micro_usd": 2_000_000,
                "suspended": false,
                "updated_at": 42,
            }
        }))
        .expect("the typed answer");
        assert_eq!(decoded, answer);
    }

    #[test]
    fn an_explicit_zero_changes_a_nonzero_environment_default() {
        assert!(
            explicit_rate_changes(65_000, Some(0)),
            "PATCH $0 over a $0.065 deployment default must notify workers"
        );
        assert!(!explicit_rate_changes(65_000, Some(65_000)));
        assert!(!explicit_rate_changes(0, Some(0)));
        assert!(!explicit_rate_changes(65_000, None));
    }

    /// Removes every named field from a JSON object and its descendants.
    fn strip_fields(value: &mut serde_json::Value, fields: &[&str]) {
        match value {
            serde_json::Value::Object(object) => {
                for field in fields {
                    object.remove(*field);
                }
                for child in object.values_mut() {
                    strip_fields(child, fields);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    strip_fields(item, fields);
                }
            }
            _ => {}
        }
    }

    /// The typed Host CLI must read the N-1 Host answers that predate the
    /// Hosted Compute fields instead of reporting invalid JSON.
    #[test]
    fn an_n_minus_one_host_answer_deserializes_with_defaults() {
        let space_id = Id::new();
        let config = HostDeploymentConfig {
            updated_at: 7,
            ..HostDeploymentConfig::default()
        };
        let mut config_json = serde_json::to_value(&config).expect("the config JSON");
        strip_fields(
            &mut config_json,
            &[
                "hosted_compute_rate_micro_usd_per_hour",
                "hosted_compute_rate_configured",
                "hosted_compute_paused",
            ],
        );
        let decoded_config: HostDeploymentConfig =
            serde_json::from_value(config_json).expect("an N-1 config answer");
        assert_eq!(
            decoded_config, config,
            "missing rate fields fall back to unconfigured and Free"
        );

        let current_overview = AdminCreditsOverview {
            config: config.clone(),
            compute_supported: true,
            total_granted_micro_usd: 10,
            total_spent_micro_usd: 3,
            total_compute_spent_micro_usd: 2,
            total_compute_seconds: 60,
            active_remaining_exposure_micro_usd: 7,
            deleted_frozen_remaining_micro_usd: 0,
            spaces: vec![AdminSpaceCreditRow {
                space_id,
                space_name: "Space".to_owned(),
                space_address: "space".to_owned(),
                space_host: None,
                space_status: "active".to_owned(),
                owner_email: "owner@example.com".to_owned(),
                granted_micro_usd: 10,
                spent_micro_usd: 3,
                compute_spent_micro_usd: 2,
                compute_seconds: 60,
                remaining_micro_usd: 7,
                suspended: false,
                updated_at: 1,
            }],
        };
        let mut overview_json = serde_json::to_value(&current_overview).expect("the overview JSON");
        strip_fields(
            &mut overview_json,
            &[
                "hosted_compute_rate_micro_usd_per_hour",
                "hosted_compute_rate_configured",
                "hosted_compute_paused",
                "compute_supported",
                "total_compute_spent_micro_usd",
                "total_compute_seconds",
                "compute_spent_micro_usd",
                "compute_seconds",
            ],
        );
        let decoded_overview: AdminCreditsOverview =
            serde_json::from_value(overview_json).expect("an N-1 credits overview");
        assert!(!decoded_overview.compute_supported);
        assert_eq!(decoded_overview.total_compute_spent_micro_usd, 0);
        assert_eq!(decoded_overview.total_compute_seconds, 0);
        assert_eq!(
            decoded_overview
                .config
                .hosted_compute_rate_micro_usd_per_hour,
            0
        );
        assert!(!decoded_overview.config.hosted_compute_rate_configured);
        assert!(!decoded_overview.config.hosted_compute_paused);
        assert_eq!(decoded_overview.spaces.len(), 1);
        assert_eq!(decoded_overview.spaces[0].compute_spent_micro_usd, 0);
        assert_eq!(decoded_overview.spaces[0].compute_seconds, 0);
        assert_eq!(decoded_overview.spaces[0].granted_micro_usd, 10);

        let current_usage = AdminUsageSummary {
            period: UsagePeriod::Month,
            kind: UsageKindFilter::Compute,
            total_cost_micro_usd: 5,
            model_cost_micro_usd: 3,
            compute_cost_micro_usd: 2,
            compute_seconds: 60,
            compute_sessions: 1,
            cache_savings_micro_usd: 1,
            active_remaining_exposure_micro_usd: 7,
            usage: Usage::default(),
            calls: 2,
            daily: vec![AdminDailyUsage {
                day: "2026-12-11".to_owned(),
                cost_micro_usd: 5,
                compute_cost_micro_usd: 2,
                compute_seconds: 60,
                tokens: 10,
                calls: 2,
            }],
            by_space: vec![AdminSpaceUsageRow {
                space_id,
                space_name: "Space".to_owned(),
                space_address: "space".to_owned(),
                space_host: None,
                calls: 2,
                usage: Usage::default(),
                cost_micro_usd: 5,
                compute_cost_micro_usd: 2,
                compute_seconds: 60,
                remaining_micro_usd: 7,
            }],
            by_computer: Vec::new(),
            by_model: Vec::new(),
        };
        let mut usage_json = serde_json::to_value(&current_usage).expect("the usage JSON");
        strip_fields(
            &mut usage_json,
            &[
                "kind",
                "model_cost_micro_usd",
                "compute_cost_micro_usd",
                "compute_seconds",
                "compute_sessions",
                "by_computer",
            ],
        );
        let decoded_usage: AdminUsageSummary =
            serde_json::from_value(usage_json).expect("an N-1 usage answer");
        assert_eq!(decoded_usage.kind, UsageKindFilter::All);
        assert_eq!(decoded_usage.model_cost_micro_usd, 0);
        assert_eq!(decoded_usage.compute_cost_micro_usd, 0);
        assert_eq!(decoded_usage.compute_seconds, 0);
        assert_eq!(decoded_usage.compute_sessions, 0);
        assert!(decoded_usage.by_computer.is_empty());
        assert_eq!(decoded_usage.total_cost_micro_usd, 5);
        assert_eq!(decoded_usage.daily.len(), 1);
        assert_eq!(decoded_usage.daily[0].compute_cost_micro_usd, 0);
        assert_eq!(decoded_usage.daily[0].compute_seconds, 0);
        assert_eq!(decoded_usage.by_space.len(), 1);
        assert_eq!(decoded_usage.by_space[0].compute_cost_micro_usd, 0);
        assert_eq!(decoded_usage.by_space[0].compute_seconds, 0);
    }

    #[test]
    fn credit_summary_carries_the_configured_billing_support_url() {
        let record = HostSpaceCreditRecord {
            space_id: Id::new(),
            granted_micro_usd: 10_000_000,
            spent_micro_usd: 3_000_000,
            compute_spent_micro_usd: 1_000_000,
            suspended: false,
            updated_at: 42,
        };
        let config = HostDeploymentConfig::default();
        let configured =
            super::credit_summary(&record, &config, Some("https://example.com/credits"));
        assert_eq!(
            configured.billing_support_url.as_deref(),
            Some("https://example.com/credits")
        );
        assert!(
            super::credit_summary(&record, &config, None)
                .billing_support_url
                .is_none()
        );
    }

    #[test]
    fn assemble_deployment_usage_merges_daily_spaces_and_excludes_deleted_exposure() {
        use std::collections::HashMap;

        use super::{SpaceUsageMetadata, assemble_deployment_usage};
        use crate::store::{
            HostComputeDayUsage, HostComputeSpaceUsage, HostComputeUsageAggregate,
            HostComputerUsageGroup, HostModelDayUsage, HostModelUsageAggregate,
            HostModelUsageGroup, HostSpaceModelUsage,
        };

        let active_space = Id::new();
        let deleted_space = Id::new();
        let gone_space = Id::new();
        let known_provider = Id::new();
        let gone_provider = Id::new();

        let spaces = HashMap::from([
            (
                active_space,
                SpaceUsageMetadata {
                    name: "Alpha".to_owned(),
                    address: "alpha".to_owned(),
                    host: "alpha.example.com".to_owned(),
                    deleted: false,
                },
            ),
            (
                deleted_space,
                SpaceUsageMetadata {
                    name: "Old".to_owned(),
                    address: "old".to_owned(),
                    host: "old.example.com".to_owned(),
                    deleted: true,
                },
            ),
        ]);
        let credits = HashMap::from([
            (
                active_space,
                HostSpaceCreditRecord {
                    space_id: active_space,
                    granted_micro_usd: 1_000,
                    spent_micro_usd: 350,
                    compute_spent_micro_usd: 100,
                    suspended: false,
                    updated_at: 1,
                },
            ),
            (
                deleted_space,
                HostSpaceCreditRecord {
                    space_id: deleted_space,
                    granted_micro_usd: 5_000,
                    spent_micro_usd: 100,
                    compute_spent_micro_usd: 0,
                    suspended: false,
                    updated_at: 1,
                },
            ),
            (
                gone_space,
                HostSpaceCreditRecord {
                    space_id: gone_space,
                    granted_micro_usd: 9_000,
                    spent_micro_usd: 0,
                    compute_spent_micro_usd: 0,
                    suspended: false,
                    updated_at: 1,
                },
            ),
        ]);
        let providers = HashMap::from([(known_provider, "Acme".to_owned())]);

        let model = HostModelUsageAggregate {
            calls: 5,
            usage: Usage {
                uncached_input: 100,
                output: 50,
                ..Usage::default()
            },
            cost_micro_usd: 300,
            cache_savings_micro_usd: 25,
            daily: vec![
                HostModelDayUsage {
                    day: "2026-12-02".to_owned(),
                    calls: 3,
                    tokens: 90,
                    cost_micro_usd: 200,
                },
                HostModelDayUsage {
                    day: "2026-12-01".to_owned(),
                    calls: 2,
                    tokens: 60,
                    cost_micro_usd: 100,
                },
            ],
            spaces: vec![
                HostSpaceModelUsage {
                    space_id: active_space,
                    calls: 3,
                    usage: Usage::default(),
                    cost_micro_usd: 100,
                },
                HostSpaceModelUsage {
                    space_id: gone_space,
                    calls: 2,
                    usage: Usage::default(),
                    cost_micro_usd: 200,
                },
            ],
            models: vec![
                HostModelUsageGroup {
                    provider_id: known_provider,
                    model_name: "m1".to_owned(),
                    calls: 3,
                    usage: Usage::default(),
                    cost_micro_usd: 100,
                    cache_savings_micro_usd: 10,
                },
                HostModelUsageGroup {
                    provider_id: gone_provider,
                    model_name: "m2".to_owned(),
                    calls: 2,
                    usage: Usage::default(),
                    cost_micro_usd: 200,
                    cache_savings_micro_usd: 15,
                },
            ],
        };
        let compute = HostComputeUsageAggregate {
            cost_micro_usd: 450,
            seconds: 180,
            sessions: 4,
            daily: vec![
                HostComputeDayUsage {
                    day: "2026-12-02".to_owned(),
                    cost_micro_usd: 150,
                    seconds: 60,
                },
                HostComputeDayUsage {
                    day: "2026-12-03".to_owned(),
                    cost_micro_usd: 300,
                    seconds: 120,
                },
            ],
            spaces: vec![HostComputeSpaceUsage {
                space_id: active_space,
                cost_micro_usd: 450,
                seconds: 180,
                sessions: 4,
            }],
            computers: vec![HostComputerUsageGroup {
                space_id: active_space,
                computer_id: Id::new(),
                sessions: 4,
                seconds: 180,
                cost_micro_usd: 450,
            }],
        };

        let summary = assemble_deployment_usage(
            UsagePeriod::Month,
            UsageKindFilter::All,
            Some(&model),
            Some(&compute),
            &spaces,
            &credits,
            &providers,
        );

        assert_eq!(summary.total_cost_micro_usd, 750);
        assert_eq!(summary.model_cost_micro_usd, 300);
        assert_eq!(summary.compute_cost_micro_usd, 450);
        assert_eq!(summary.compute_seconds, 180);
        assert_eq!(summary.compute_sessions, 4);
        assert_eq!(summary.cache_savings_micro_usd, 25);
        assert_eq!(
            summary.active_remaining_exposure_micro_usd, 650,
            "deleted and missing Spaces are excluded from active exposure"
        );

        let days: Vec<&str> = summary.daily.iter().map(|d| d.day.as_str()).collect();
        assert_eq!(days, vec!["2026-12-01", "2026-12-02", "2026-12-03"]);
        assert_eq!(summary.daily[1].cost_micro_usd, 350);
        assert_eq!(summary.daily[1].compute_cost_micro_usd, 150);
        assert_eq!(summary.daily[1].compute_seconds, 60);
        assert_eq!(summary.daily[1].calls, 3);
        assert_eq!(summary.daily[2].cost_micro_usd, 300);
        assert_eq!(summary.daily[2].calls, 0);

        assert_eq!(summary.by_space.len(), 2);
        assert_eq!(summary.by_space[0].space_id, active_space);
        assert_eq!(summary.by_space[0].cost_micro_usd, 550);
        assert_eq!(summary.by_space[0].compute_cost_micro_usd, 450);
        assert_eq!(summary.by_space[1].space_id, gone_space);
        assert_eq!(summary.by_space[1].space_name, "Deleted Space");
        assert_eq!(summary.by_space[1].space_host, None);

        assert_eq!(summary.by_model[0].provider_name, "Deployment");
        assert_eq!(summary.by_model[1].provider_name, "Acme");
    }

    mod prop_tests {
        use std::collections::{BTreeMap, HashMap};

        use neha::id::Id;
        use neha::surface::UsagePeriod;
        use neha::usage::{Usage, UsageKindFilter};
        use proptest::prelude::*;

        use super::super::{SpaceUsageMetadata, assemble_deployment_usage};
        use crate::store::{
            HostComputeDayUsage, HostComputeSpaceUsage, HostComputeUsageAggregate,
            HostComputerUsageGroup, HostModelDayUsage, HostModelUsageAggregate,
            HostModelUsageGroup, HostSpaceCreditRecord, HostSpaceModelUsage,
        };

        fn fixed_id(tag: &[u8], idx: u8) -> Id {
            Id::from_deterministic(0, &[tag, &[idx]])
        }

        fn day_label(idx: u8) -> String {
            format!("2026-12-{:02}", (idx % 28) + 1)
        }

        proptest! {
            #[test]
            fn assemble_deployment_usage_preserves_rollups_daily_merge_and_active_exposure(
                active_flags in proptest::collection::vec(any::<bool>(), 1..=6),
                credit_pairs in proptest::collection::vec((0u64..100_000, 0u64..100_000), 1..=6),
                model_days in proptest::collection::vec((0u8..10, 0u64..1_000, 0u64..50_000, 0u64..100_000), 0..10),
                compute_days in proptest::collection::vec((0u8..10, 0u64..100_000, 0u64..10_000), 0..10),
                model_space_costs in proptest::collection::vec((0u8..6, 0u64..1_000, 0u64..100_000), 0..8),
                compute_space_costs in proptest::collection::vec((0u8..6, 0u64..100_000, 0u64..10_000), 0..8),
                include_model in any::<bool>(),
                include_compute in any::<bool>(),
            ) {
                let space_count = active_flags.len().min(credit_pairs.len());
                let mut spaces = HashMap::new();
                let mut credits = HashMap::new();
                let mut expected_exposure = 0u64;

                for idx in 0..space_count {
                    let id = fixed_id(b"usage-space", idx as u8);
                    let deleted = !active_flags[idx];
                    spaces.insert(
                        id,
                        SpaceUsageMetadata {
                            name: format!("Space {idx}"),
                            address: format!("space-{idx}"),
                            host: format!("space-{idx}.example.com"),
                            deleted,
                        },
                    );
                    let (granted, spent) = credit_pairs[idx];
                    credits.insert(
                        id,
                        HostSpaceCreditRecord {
                            space_id: id,
                            granted_micro_usd: granted,
                            spent_micro_usd: spent,
                            compute_spent_micro_usd: 0,
                            suspended: false,
                            updated_at: 0,
                        },
                    );
                    if !deleted {
                        expected_exposure =
                            expected_exposure.saturating_add(granted.saturating_sub(spent));
                    }
                }
                // Extra credit row for a Space missing from `spaces` must never enter exposure.
                let orphan_id = fixed_id(b"usage-orphan", 99);
                credits.insert(
                    orphan_id,
                    HostSpaceCreditRecord {
                        space_id: orphan_id,
                        granted_micro_usd: 777_777,
                        spent_micro_usd: 0,
                        compute_spent_micro_usd: 0,
                        suspended: false,
                        updated_at: 0,
                    },
                );

                // Deduplicate per-space entries (SQL GROUP BY space_id yields unique rows).
                let mut model_by_space = BTreeMap::new();
                for (raw_idx, calls, cost) in &model_space_costs {
                    let idx = *raw_idx % (space_count as u8);
                    model_by_space.insert(fixed_id(b"usage-space", idx), (*calls, *cost));
                }
                let mut compute_by_space = BTreeMap::new();
                for (raw_idx, cost, secs) in &compute_space_costs {
                    let idx = *raw_idx % (space_count as u8);
                    compute_by_space.insert(fixed_id(b"usage-space", idx), (*cost, *secs));
                }

                let model_cost: u64 = model_days.iter().map(|d| d.3).fold(0, u64::saturating_add);
                let compute_cost: u64 = compute_days.iter().map(|d| d.1).fold(0, u64::saturating_add);
                let model_agg = HostModelUsageAggregate {
                    calls: model_days.iter().map(|d| d.1).fold(0, u64::saturating_add),
                    usage: Usage::default(),
                    cost_micro_usd: model_cost,
                    cache_savings_micro_usd: 0,
                    daily: model_days
                        .iter()
                        .map(|(day, calls, tokens, cost)| HostModelDayUsage {
                            day: day_label(*day),
                            calls: *calls,
                            tokens: *tokens,
                            cost_micro_usd: *cost,
                        })
                        .collect(),
                    spaces: model_by_space
                        .iter()
                        .map(|(&space_id, &(calls, cost_micro_usd))| HostSpaceModelUsage {
                            space_id,
                            calls,
                            usage: Usage::default(),
                            cost_micro_usd,
                        })
                        .collect(),
                    models: vec![HostModelUsageGroup {
                        provider_id: fixed_id(b"prov", 0),
                        model_name: "m".to_owned(),
                        calls: 1,
                        usage: Usage::default(),
                        cost_micro_usd: model_cost,
                        cache_savings_micro_usd: 0,
                    }],
                };
                let compute_agg = HostComputeUsageAggregate {
                    cost_micro_usd: compute_cost,
                    seconds: compute_days.iter().map(|d| d.2).fold(0, u64::saturating_add),
                    sessions: compute_by_space.len() as u64,
                    daily: compute_days
                        .iter()
                        .map(|(day, cost, secs)| HostComputeDayUsage {
                            day: day_label(*day),
                            cost_micro_usd: *cost,
                            seconds: *secs,
                        })
                        .collect(),
                    spaces: compute_by_space
                        .iter()
                        .map(|(&space_id, &(cost_micro_usd, seconds))| HostComputeSpaceUsage {
                            space_id,
                            cost_micro_usd,
                            seconds,
                            sessions: 1,
                        })
                        .collect(),
                    computers: compute_by_space
                        .iter()
                        .enumerate()
                        .map(|(i, (&space_id, &(cost_micro_usd, seconds)))| HostComputerUsageGroup {
                            space_id,
                            computer_id: fixed_id(b"comp", i as u8),
                            sessions: 1,
                            seconds,
                            cost_micro_usd,
                        })
                        .collect(),
                };

                let summary = assemble_deployment_usage(
                    UsagePeriod::Month,
                    UsageKindFilter::All,
                    include_model.then_some(&model_agg),
                    include_compute.then_some(&compute_agg),
                    &spaces,
                    &credits,
                    &HashMap::new(),
                );

                prop_assert_eq!(summary.active_remaining_exposure_micro_usd, expected_exposure);
                prop_assert_eq!(
                    summary.total_cost_micro_usd,
                    summary.model_cost_micro_usd.saturating_add(summary.compute_cost_micro_usd)
                );
                prop_assert_eq!(summary.model_cost_micro_usd, if include_model { model_cost } else { 0 });
                prop_assert_eq!(summary.compute_cost_micro_usd, if include_compute { compute_cost } else { 0 });

                // Daily points are strictly ascending by day and total cost equals model + compute.
                for pair in summary.daily.windows(2) {
                    prop_assert!(pair[0].day < pair[1].day);
                }
                let daily_total: u64 = summary
                    .daily
                    .iter()
                    .map(|d| d.cost_micro_usd)
                    .fold(0, u64::saturating_add);
                prop_assert_eq!(daily_total, summary.total_cost_micro_usd);

                // Breakdown tables are descending by cost_micro_usd.
                for pair in summary.by_space.windows(2) {
                    prop_assert!(pair[0].cost_micro_usd >= pair[1].cost_micro_usd);
                }
                for pair in summary.by_computer.windows(2) {
                    prop_assert!(pair[0].cost_micro_usd >= pair[1].cost_micro_usd);
                }
                for pair in summary.by_model.windows(2) {
                    prop_assert!(pair[0].cost_micro_usd >= pair[1].cost_micro_usd);
                }
            }
        }
    }
}
