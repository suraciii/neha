//! Wire shapes for Account-bound Deployment credit management, self-service
//! Account billing, and Deployment usage analytics.

use neha::id::Id;
use neha::surface::{AccountCreditSummary, UsagePeriod};
use neha::usage::{Usage, UsageKindFilter};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::store::{HostAccountCreditGrant, HostDeploymentConfig};

/// Request payload for updating global Deployment billing policy.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminBillingConfigPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_models_paused: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "hosted_compute_rate_milli_credits_per_hour"
    )]
    pub hosted_compute_rate_micro_usd_per_hour: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosted_compute_paused: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "default_initial_credit_milli_credits"
    )]
    pub default_initial_credit_micro_usd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_model_id: Option<Option<Id>>,
    /// Credits per `$1` of built-in USD Catalog reference price (`1..=100_000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub catalog_credits_per_usd: Option<u64>,
    /// When `true`, re-prices existing catalog-matched Deployment Models using
    /// the active `catalog_credits_per_usd` scale without touching custom
    /// uncatalogued Models or historical usage ledgers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resync_catalog_prices: Option<bool>,
}

/// Operator-facing view of one Account's Deployment credit balance.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAccountCreditRow {
    pub account_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub username: Option<String>,
    pub display_name: String,
    pub account_status: String,
    #[serde(default)]
    pub space_count: u32,
    pub granted_micro_usd: u64,
    pub spent_micro_usd: u64,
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
    pub accounts: Vec<AdminAccountCreditRow>,
}

/// Detail returned by `GET /api/host/admin/credits/{account_id}`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAccountCreditDetail {
    pub account: AdminAccountCreditRow,
    pub grants: Vec<HostAccountCreditGrant>,
}

/// One Account's credit balance as a credit adjustment answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCreditBalanceView {
    /// The Account.
    pub account_id: Id,
    /// Deployment credit granted so far, in micro-USD.
    pub granted_micro_usd: u64,
    /// Deployment credit spent so far, in micro-USD.
    pub spent_micro_usd: u64,
    /// Consumed Deployment spend attributable to Hosted Compute, in micro-USD.
    pub compute_spent_micro_usd: u64,
    /// Whether the Account is suspended from Deployment hosted resources.
    pub suspended: bool,
    /// When the balance last changed, in microseconds since the Unix epoch.
    pub updated_at: i64,
}

/// The answer of one credit grant, revoke, or suspension change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCreditAdjustmentResponse {
    /// The Account's balance after the change.
    pub credit: AdminCreditBalanceView,
}

/// Operator-facing Deployment hosted usage summary.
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
    #[serde(default)]
    pub by_account: Vec<AdminAccountUsageRow>,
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

/// Operator-facing Deployment usage aggregated by Account.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAccountUsageRow {
    pub account_id: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub username: Option<String>,
    pub display_name: String,
    pub calls: u64,
    pub usage: Usage,
    pub cost_micro_usd: u64,
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    #[serde(default)]
    pub compute_seconds: u64,
    pub remaining_micro_usd: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpaceUsageRow {
    pub space_id: Id,
    pub space_name: String,
    pub space_address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_host: Option<String>,
    pub calls: u64,
    pub usage: Usage,
    pub cost_micro_usd: u64,
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    #[serde(default)]
    pub compute_seconds: u64,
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

/// One Space's share of the signed-in Account's Deployment usage.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AccountSpaceUsageRow {
    pub space_id: Id,
    pub space_name: String,
    pub space_address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_host: Option<String>,
    pub calls: u64,
    pub usage: Usage,
    pub cost_micro_usd: u64,
    #[serde(default)]
    pub compute_cost_micro_usd: u64,
    #[serde(default)]
    pub compute_seconds: u64,
}

/// Self-service cross-Space Deployment usage summary for the signed-in Account.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AccountUsageSummary {
    pub period: UsagePeriod,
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
    pub usage: Usage,
    pub calls: u64,
    pub daily: Vec<AdminDailyUsage>,
    pub by_space: Vec<AccountSpaceUsageRow>,
    pub by_model: Vec<AdminModelUsageRow>,
}

/// Self-service Account billing overview returned by `GET /api/host/billing`.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AccountBillingOverview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub credit: Option<AccountCreditSummary>,
    #[serde(default)]
    pub compute_supported: bool,
    #[serde(default)]
    pub compute_rate_micro_usd_per_hour: u64,
    #[serde(default)]
    pub compute_paused: bool,
    pub grants: Vec<HostAccountCreditGrant>,
    pub usage: AccountUsageSummary,
}
