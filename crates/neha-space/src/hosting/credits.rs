//! Control Plane Space credit pools, grant/revoke audit operations, Host
//! Deployment usage analytics, and the Space-facing credit seam (DP7).

use std::collections::{BTreeMap, HashMap, HashSet};

use neha::id::Id;
use neha::surface::{SpaceCreditSummary, UsagePeriod};
use neha::time::Timestamp;
use neha::usage::{ComputePolicy, Usage, UsageKindFilter};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::seam::{ComputeUsageDebit, UsageDebit};
use crate::billing::{build_credit_summary_with_compute, period_start_micros};

use super::store::{HostDeploymentConfig, HostError, HostSpaceCreditGrant, HostSpaceCreditRecord};
use super::{ControlPlane, HostAccount, HostingError};

/// Largest Hosted Compute hourly rate an Operator may configure ($1000/hr).
///
/// The rate is an integer micro-USD value, so this only guards against an
/// obvious input mistake (for example an extra order of magnitude) rather than
/// expressing a business cap.
const MAX_HOSTED_COMPUTE_RATE_MICRO_USD_PER_HOUR: u64 = 1_000_000_000;

/// Request payload for updating global Deployment billing policy.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminBillingConfigPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_models_paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted_compute_rate_micro_usd_per_hour: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted_compute_paused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_initial_credit_micro_usd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_model_id: Option<Option<Id>>,
}

/// Operator-facing view of one Space's credit balance.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpaceCreditRow {
    pub space_id: Id,
    pub space_name: String,
    pub space_address: String,
    pub space_status: String,
    pub owner_email: String,
    pub granted_micro_usd: u64,
    pub spent_micro_usd: u64,
    // Fields added after the first typed Host CLI release: an N-1 Control
    // Plane omits them, and a strict deserializer must still read the answer.
    #[serde(default)]
    pub compute_spent_micro_usd: u64,
    #[serde(default)]
    pub compute_seconds: u64,
    pub remaining_micro_usd: u64,
    pub suspended: bool,
    pub updated_at: i64,
}

/// Overview returned by `GET /api/host/admin/credits`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCreditsOverview {
    pub config: HostDeploymentConfig,
    #[serde(default)]
    pub compute_supported: bool,
    pub total_granted_micro_usd: u64,
    pub total_spent_micro_usd: u64,
    #[serde(default)]
    pub total_compute_spent_micro_usd: u64,
    #[serde(default)]
    pub total_compute_seconds: u64,
    pub active_remaining_exposure_micro_usd: u64,
    pub deleted_frozen_remaining_micro_usd: u64,
    pub spaces: Vec<AdminSpaceCreditRow>,
}

/// Detail returned by `GET /api/host/admin/credits/{space_id}`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpaceCreditDetail {
    pub space: AdminSpaceCreditRow,
    pub grants: Vec<HostSpaceCreditGrant>,
}

/// One Space's credit balance as a credit adjustment answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCreditBalanceView {
    /// The Space.
    pub space_id: Id,
    /// Deployment credit granted so far, in micro-USD.
    pub granted_micro_usd: u64,
    /// Deployment credit spent so far, in micro-USD.
    pub spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Hosted Compute, in micro-USD.
    pub compute_spent_micro_usd: u64,
    /// Whether the Space is suspended from Deployment Models.
    pub suspended: bool,
    /// When the balance last changed, in microseconds since the Unix epoch.
    pub updated_at: i64,
}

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

/// The answer of one credit grant, revoke, or suspension change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCreditAdjustmentResponse {
    /// The Space's balance after the change.
    pub credit: AdminCreditBalanceView,
}

/// Operator-facing Deployment hosted Model usage summary.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminUsageSummary {
    pub period: UsagePeriod,
    /// The usage family the Host actually returned; the request may omit it.
    #[serde(default)]
    pub kind: UsageKindFilter,
    pub total_cost_micro_usd: u64,
    #[serde(default)]
    pub model_cost_micro_usd: u64,
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    #[serde(default)]
    pub compute_seconds: u64,
    #[serde(default)]
    pub compute_sessions: u64,
    pub cache_savings_micro_usd: u64,
    pub active_remaining_exposure_micro_usd: u64,
    pub usage: Usage,
    pub calls: u64,
    pub daily: Vec<AdminDailyUsage>,
    pub by_space: Vec<AdminSpaceUsageRow>,
    #[serde(default)]
    pub by_computer: Vec<AdminComputerUsageRow>,
    pub by_model: Vec<AdminModelUsageRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminDailyUsage {
    pub day: String,
    pub cost_micro_usd: u64,
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    #[serde(default)]
    pub compute_seconds: u64,
    pub tokens: u64,
    pub calls: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpaceUsageRow {
    pub space_id: Id,
    pub space_name: String,
    pub space_address: String,
    pub calls: u64,
    pub usage: Usage,
    pub cost_micro_usd: u64,
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    #[serde(default)]
    pub compute_seconds: u64,
    pub remaining_micro_usd: u64,
}

/// Operator-facing Hosted Compute usage for one Computer.
///
/// The Control Plane ledger snapshots no Computer name, so only the identifier
/// travels with the aggregate.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminComputerUsageRow {
    pub space_id: Id,
    pub computer_id: Id,
    pub sessions: u64,
    pub seconds: u64,
    pub cost_micro_usd: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminModelUsageRow {
    pub provider_id: Id,
    pub provider_name: String,
    pub model_name: String,
    pub calls: u64,
    pub usage: Usage,
    pub cost_micro_usd: u64,
    pub cache_savings_micro_usd: u64,
}

impl ControlPlane {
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
        if compute_policy_changed {
            // A price or pause change alters admission for every running Space,
            // so wake each worker manager instead of waiting for its next slice.
            for space in self.store.all_space_rows().await? {
                crate::workers::notify_demand_for_space(space.id);
            }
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
            rows.push(AdminSpaceCreditRow {
                space_id: space.id,
                space_name: space.name,
                space_address: space.address,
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
        Ok(AdminSpaceCreditDetail {
            space: AdminSpaceCreditRow {
                space_id: space.id,
                space_name: space.name,
                space_address: space.address,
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
        crate::workers::notify_demand_for_space(space_id);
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
        crate::workers::notify_demand_for_space(space_id);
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
        crate::workers::notify_demand_for_space(space_id);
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
        let rows = if kind.includes_model() {
            self.store
                .list_deployment_usage(since, space_filter)
                .await?
        } else {
            Vec::new()
        };
        let compute_rows = if kind.includes_compute() {
            self.store
                .list_host_compute_usage(since, space_filter)
                .await?
        } else {
            Vec::new()
        };
        let spaces: HashMap<Id, (String, String, bool)> = self
            .store
            .all_space_rows()
            .await?
            .into_iter()
            .map(|s| {
                let deleted = s.deleted_at.is_some() || s.status == "deleted";
                (s.id, (s.name, s.address, deleted))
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

        let active_remaining_exposure_micro_usd: u64 = credits
            .values()
            .filter(|c| {
                spaces
                    .get(&c.space_id)
                    .is_some_and(|(_, _, deleted)| !deleted)
            })
            .map(|c| c.granted_micro_usd.saturating_sub(c.spent_micro_usd))
            .fold(0u64, u64::saturating_add);

        let mut total_cost = 0u64;
        let mut cache_savings = 0u64;
        let mut total_usage = Usage::default();
        let mut calls = 0u64;
        let mut daily_map: BTreeMap<String, AdminDailyUsage> = BTreeMap::new();
        let mut space_map: HashMap<Id, (u64, Usage, u64)> = HashMap::new();
        let mut model_map: HashMap<(Id, String), (u64, Usage, u64, u64)> = HashMap::new();
        let mut compute_cost = 0u64;
        let mut compute_seconds = 0u64;
        let mut compute_sessions: HashSet<(Id, String)> = HashSet::new();
        let mut compute_space_map: HashMap<Id, (u64, u64)> = HashMap::new();
        let mut compute_computer_map: HashMap<Id, (Id, u64, u64, HashSet<String>)> = HashMap::new();

        for row in rows {
            calls = calls.saturating_add(1);
            total_cost = total_cost.saturating_add(row.cost_micro_usd);
            cache_savings = cache_savings.saturating_add(row.cache_savings_micro_usd);
            total_usage += row.usage;

            let day = daily_map
                .entry(row.day_key.clone())
                .or_insert_with(|| AdminDailyUsage {
                    day: row.day_key,
                    cost_micro_usd: 0,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: 0,
                    calls: 0,
                });
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(row.cost_micro_usd);
            day.tokens = day.tokens.saturating_add(row.usage.budgeted());
            day.calls = day.calls.saturating_add(1);

            let space_entry = space_map
                .entry(row.space_id)
                .or_insert_with(|| (0, Usage::default(), 0));
            space_entry.0 = space_entry.0.saturating_add(1);
            space_entry.1 += row.usage;
            space_entry.2 = space_entry.2.saturating_add(row.cost_micro_usd);

            let model_entry = model_map
                .entry((row.provider_id, row.model_name))
                .or_insert_with(|| (0, Usage::default(), 0, 0));
            model_entry.0 = model_entry.0.saturating_add(1);
            model_entry.1 += row.usage;
            model_entry.2 = model_entry.2.saturating_add(row.cost_micro_usd);
            model_entry.3 = model_entry.3.saturating_add(row.cache_savings_micro_usd);
        }

        for row in compute_rows {
            compute_cost = compute_cost.saturating_add(row.cost_micro_usd);
            compute_seconds = compute_seconds.saturating_add(row.duration_seconds);
            compute_sessions.insert((row.space_id, row.session_id.clone()));

            let space_entry = compute_space_map.entry(row.space_id).or_default();
            space_entry.0 = space_entry.0.saturating_add(row.duration_seconds);
            space_entry.1 = space_entry.1.saturating_add(row.cost_micro_usd);
            space_map
                .entry(row.space_id)
                .or_insert_with(|| (0, Usage::default(), 0));

            let computer_entry = compute_computer_map
                .entry(row.computer_id)
                .or_insert_with(|| (row.space_id, 0, 0, HashSet::new()));
            computer_entry.1 = computer_entry.1.saturating_add(row.duration_seconds);
            computer_entry.2 = computer_entry.2.saturating_add(row.cost_micro_usd);
            computer_entry.3.insert(row.session_id);

            let day = daily_map
                .entry(row.day_key.clone())
                .or_insert_with(|| AdminDailyUsage {
                    day: row.day_key,
                    cost_micro_usd: 0,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: 0,
                    calls: 0,
                });
            day.compute_cost_micro_usd = day
                .compute_cost_micro_usd
                .saturating_add(row.cost_micro_usd);
            day.compute_seconds = day.compute_seconds.saturating_add(row.duration_seconds);
            // The day's total covers both families, matching the summary total
            // and the Space-level `DailyUsagePoint`.
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(row.cost_micro_usd);
        }

        let mut by_space: Vec<AdminSpaceUsageRow> = space_map
            .into_iter()
            .map(|(space_id, (calls, usage, cost))| {
                let (space_name, space_address) = spaces
                    .get(&space_id)
                    .map(|(n, a, _)| (n.clone(), a.clone()))
                    .unwrap_or_else(|| ("Deleted Space".to_owned(), String::new()));
                let remaining = credits
                    .get(&space_id)
                    .map_or(0, |c| c.granted_micro_usd.saturating_sub(c.spent_micro_usd));
                let (compute_seconds, compute_cost) = compute_space_map
                    .get(&space_id)
                    .copied()
                    .unwrap_or_default();
                AdminSpaceUsageRow {
                    space_id,
                    space_name,
                    space_address,
                    calls,
                    usage,
                    cost_micro_usd: cost.saturating_add(compute_cost),
                    compute_cost_micro_usd: compute_cost,
                    compute_seconds,
                    remaining_micro_usd: remaining,
                }
            })
            .collect();
        by_space.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

        let mut by_computer: Vec<AdminComputerUsageRow> = compute_computer_map
            .into_iter()
            .map(
                |(computer_id, (space_id, seconds, cost, sessions))| AdminComputerUsageRow {
                    space_id,
                    computer_id,
                    sessions: sessions.len() as u64,
                    seconds,
                    cost_micro_usd: cost,
                },
            )
            .collect();
        by_computer.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

        let mut by_model: Vec<AdminModelUsageRow> = model_map
            .into_iter()
            .map(
                |((provider_id, model_name), (calls, usage, cost, savings))| AdminModelUsageRow {
                    provider_id,
                    provider_name: providers
                        .get(&provider_id)
                        .cloned()
                        .unwrap_or_else(|| "Deployment".to_owned()),
                    model_name,
                    calls,
                    usage,
                    cost_micro_usd: cost,
                    cache_savings_micro_usd: savings,
                },
            )
            .collect();
        by_model.sort_by_key(|a| std::cmp::Reverse(a.cost_micro_usd));

        let model_cost = total_cost;
        Ok(AdminUsageSummary {
            period,
            kind,
            total_cost_micro_usd: model_cost.saturating_add(compute_cost),
            model_cost_micro_usd: model_cost,
            compute_cost_micro_usd: compute_cost,
            compute_seconds,
            compute_sessions: compute_sessions.len() as u64,
            cache_savings_micro_usd: cache_savings,
            active_remaining_exposure_micro_usd,
            usage: total_usage,
            calls,
            daily: daily_map.into_values().collect(),
            by_space,
            by_computer,
            by_model,
        })
    }
}

/// Builds a `SpaceCreditSummary` that keeps Model and Hosted Compute spend apart.
fn credit_summary(
    record: &HostSpaceCreditRecord,
    config: &HostDeploymentConfig,
) -> SpaceCreditSummary {
    build_credit_summary_with_compute(
        record.granted_micro_usd,
        record.spent_micro_usd,
        record.compute_spent_micro_usd,
        record.suspended,
        config.managed_models_paused,
    )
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
    pub(super) async fn delegated_space_credit(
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
        Ok(Some(credit_summary(&record, &config)))
    }

    /// Reads this Space's effective Hosted Compute rate and global pause state.
    pub(super) async fn delegated_compute_policy(
        &self,
        _space_id: Id,
    ) -> Result<ComputePolicy, String> {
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
    pub(super) async fn delegated_record_debit(&self, debit: &UsageDebit) -> Result<(), String> {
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
    pub(super) async fn delegated_record_compute_debit(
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
        Ok(credit_summary(&record, &config))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AdminCreditAdjustmentResponse, AdminCreditBalanceView, AdminCreditsOverview,
        AdminDailyUsage, AdminSpaceCreditRow, AdminSpaceUsageRow, AdminUsageSummary,
        explicit_rate_changes,
    };
    use crate::hosting::store::{HostDeploymentConfig, HostSpaceCreditRecord};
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
    /// Hosted Compute fields (#731/#740) instead of reporting invalid JSON.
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
}
