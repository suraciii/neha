//! Wire shapes for Deployment credit management and usage analytics.

use neha::id::Id;
use neha::surface::UsagePeriod;
use neha::usage::{Usage, UsageKindFilter};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::store::{HostDeploymentConfig, HostSpaceCreditGrant};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub space_host: Option<String>,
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
