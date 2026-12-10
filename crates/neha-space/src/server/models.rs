//! The narrow Control Plane seam a delegated Space uses to read Deployment
//! hosted Models, inspect its Space credit balance, and record idempotent
//! Deployment usage debits without copying Operator API keys into the Space.

use neha::id::Id;
use neha::surface::SpaceCreditSummary;
use neha::usage::{ComputePolicy, Usage};

use crate::state::{ModelView, ProviderView};

use super::BoxFuture;

/// Read-only Deployment hosted Provider and Model catalog visible to one Space.
#[derive(Clone, Debug, Default)]
pub struct DeploymentModelCatalog {
    /// Enabled Deployment Providers with at least one published Model.
    pub providers: Vec<ProviderView>,
    /// Published Deployment Models available to this Space.
    pub models: Vec<ModelView>,
    /// Operator's recommended default Deployment Model, when configured and usable.
    pub default_model_id: Option<Id>,
    /// Whether this Space currently has positive, unsuspended, unpaused Deployment credit
    /// (gates automatic fallback to `default_model_id` when no Space default exists).
    pub funded: bool,
    /// Whether this Space has ever received Deployment credit or been explicitly suspended
    /// (so an exhausted, suspended, or paused hosted Space still surfaces its quota refusal
    /// rather than claiming the Space has no default Model).
    pub ever_funded: bool,
}

/// Resolved Deployment hosted Model runtime bundle held only in memory for one Run.
#[derive(Clone, Debug)]
pub struct DeploymentModelRuntime {
    /// Synthetic Provider view (`scope == Deployment`).
    pub provider: ProviderView,
    /// Resolved Model view (`scope == Deployment`, with Operator pricing).
    pub model: ModelView,
    /// Unsealed upstream API key held transiently in memory and never stored in Space DB.
    pub api_key: String,
}

/// Idempotent usage debit written to the Control Plane after a Deployment Model call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeploymentUsageDebit {
    /// Globally unique idempotency key (`{space_id}:{run_id}:{kind}:{seq}`).
    pub idempotency_key: String,
    /// Space whose Deployment credit balance is debited.
    pub space_id: Id,
    /// Control Plane Deployment Provider identifier.
    pub provider_id: Id,
    /// Control Plane Deployment Model identifier, when known.
    pub model_id: Option<Id>,
    /// Snapshot of the Model API name.
    pub model_name: String,
    /// Normalized token usage.
    pub usage: Usage,
    /// Authoritative charge in micro-USD.
    pub cost_micro_usd: u64,
    /// Estimated prompt cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// UTC timestamp in microseconds since Unix epoch.
    pub created_at: i64,
    /// UTC month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC day key (`YYYY-MM-DD`).
    pub day_key: String,
}

/// Idempotent Hosted Compute debit written to the Control Plane after one
/// settled run-time slice of a worker-backed Hosted Computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputeUsageDebit {
    /// Globally unique idempotency key (`compute:{space_id}:{session_id}:{slice_index}`).
    pub idempotency_key: String,
    /// Space whose Deployment credit balance is debited.
    pub space_id: Id,
    /// Hosted Computer that ran.
    pub computer_id: Id,
    /// One live Worker control-channel session.
    pub session_id: String,
    /// Zero-based slice index inside the session.
    pub slice_index: u64,
    /// Billed seconds in this slice.
    pub duration_seconds: u64,
    /// Hourly rate the slice was billed at in micro-USD.
    pub rate_micro_usd_per_hour: u64,
    /// Authoritative charge in micro-USD.
    pub cost_micro_usd: u64,
    /// UTC timestamp in microseconds since Unix epoch.
    pub created_at: i64,
    /// UTC month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC day key (`YYYY-MM-DD`).
    pub day_key: String,
}

/// The Control Plane's authoritative Hosted Compute policy for one Space.
///
/// A Hosting process reads the same `host_deployment_config` row for a
/// single-Space and a multi-Space deployment; the Space's meter asks this seam
/// instead of guessing from a local environment value, so an Operator's rate
/// change and global pause reach every Hosted Computer the same way.
pub trait HostedComputePricing: Send + Sync {
    /// Returns this Space's effective hourly rate and global pause state.
    fn compute_policy(&self, space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>>;
}

/// Control Plane seam for Deployment hosted Models and Space credit balances.
pub trait DelegatedModels: Send + Sync {
    /// Returns published Deployment Providers, Models, and the recommended default.
    fn catalog(&self, space_id: Id) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>>;

    /// Resolves one published Deployment Model with its unsealed upstream key for a Run.
    fn resolve_runtime(
        &self,
        space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>>;

    /// Reads this Space's current Deployment credit balance, or `None` when
    /// Deployment hosted Models are not configured on this Deployment.
    fn space_credit(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Option<SpaceCreditSummary>, String>>;

    /// Records one Deployment Model call idempotently and debits the Space balance.
    fn record_debit(&self, debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>>;

    /// Reads this Space's effective Hosted Compute rate and global pause state.
    ///
    /// The default answers Free for a deployment seam that predates Hosted
    /// Compute; a real Control Plane overrides it.
    fn compute_policy(&self, _space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>> {
        Box::pin(async { Ok(ComputePolicy::free()) })
    }

    /// Records one Hosted Compute slice idempotently, debits the Space
    /// balance, and returns the balance after the debit.
    fn record_compute_debit(
        &self,
        _debit: ComputeUsageDebit,
    ) -> BoxFuture<'_, Result<SpaceCreditSummary, String>> {
        Box::pin(async { Err("this Deployment does not account Hosted Compute".to_owned()) })
    }
}
