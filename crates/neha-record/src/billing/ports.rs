//! The narrow Control Plane and Worker manager ports the billing rules
//! call: the billing notifier, the Deployment Model catalog seam, and the
//! Hosted Compute pricing seam.

use neha::id::Id;
use neha::surface::SpaceCreditSummary;
use neha::usage::ComputePolicy;

use super::{ComputeUsageDebit, DeploymentUsageDebit};
use crate::state::{ModelView, ProviderView};

/// A boxed, sendable future returned by Control Plane seam calls.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The narrow billing port a Space runtime implements so Model debits can
/// wake running Hosted Computers without coupling the domain to the Worker
/// manager.
pub trait BillingNotifier: Send + Sync {
    /// Wakes the manager to re-check every running Hosted Computer.
    fn notify_billing_change(&self);

    /// Wakes the manager to re-check one owner's running Hosted Computers.
    fn notify_owner_billing_change(&self, owner: Id);
}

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
