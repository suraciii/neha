//! The narrow, server-free seam between the Control Plane and the
//! deployment runtime.
//!
//! The Control Plane owns Accounts, Sessions, the offline Space directory, and
//! the Deployment-wide Provider, credit, key, and security data. The
//! deployment runtime owns the live Spaces and their lifecycle. Adapters point
//! Runtime → Control Plane; the few operations the Control Plane needs from a
//! running Deployment go through [`SpaceControl`], which the runtime installs
//! once it exists.
//!
//! Every type here is free of the server runtime, command, run, and Space
//! state dependencies so a Control Plane file can name it without importing
//! those modules.

use std::sync::Arc;

use neha::id::Id;
use neha::usage::Usage;

use super::store::{HostModelRecord, HostProviderRecord, SessionRevocation};
use super::{HostAccount, HostSession, HostSpace, HostingError};

/// A boxed, sendable future, as the seam needs for object-safe async methods.
pub(crate) type BoxFuture<'a, T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// One published Deployment catalog plus the credit gate the Space applies.
#[derive(Clone, Debug, Default)]
pub(crate) struct DeploymentCatalog {
    /// Enabled Deployment Providers with at least one published Model.
    pub providers: Vec<HostProviderRecord>,
    /// Published Deployment Models available to this Space.
    pub models: Vec<HostModelRecord>,
    /// Operator's recommended default Deployment Model, when configured and usable.
    pub default_model_id: Option<Id>,
    /// Whether this Space currently has positive, unsuspended, unpaused Deployment credit.
    pub funded: bool,
    /// Whether this Space has ever received Deployment credit or been suspended.
    pub ever_funded: bool,
}

/// One resolved Deployment Model with its transiently unsealed upstream key.
#[derive(Clone, Debug)]
pub(crate) struct ResolvedDeploymentModel {
    /// The Provider the Model belongs to.
    pub provider: HostProviderRecord,
    /// The resolved Model.
    pub model: HostModelRecord,
    /// Unsealed upstream API key, held only in memory for one Run.
    pub api_key: String,
}

/// One idempotent Deployment credit debit as the Control Plane records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageDebit {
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

/// One idempotent Hosted Compute debit as the Control Plane records it.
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

/// The live-Space operations the Control Plane asks of a running Deployment.
///
/// The deployment runtime installs itself behind this trait once it exists; the
/// Control Plane calls it for the few identity and directory decisions whose
/// authority comes from a Space Record. No method names a server type.
pub(crate) trait SpaceControl: Send + Sync {
    /// Reconciles one Space directory from its live Record or durable backend.
    fn sync_space_id(&self, space_id: Id) -> BoxFuture<'_, Result<(), HostingError>>;

    /// Ensures the SingleOrigin default Space exists and returns it.
    fn ensure_default_space<'a>(
        &'a self,
        account: &'a HostAccount,
    ) -> BoxFuture<'a, Result<HostSpace, HostingError>>;

    /// Joins a new Account to its first Space after open sign-up.
    fn complete_open_onboarding<'a>(
        &'a self,
        account: &'a HostAccount,
        session: &'a HostSession,
    ) -> BoxFuture<'a, Option<String>>;

    /// Enters one Space under an optional disambiguated display name.
    fn enter_space_named<'a>(
        &'a self,
        account: &'a HostAccount,
        session: &'a HostSession,
        space_id: Id,
        display_name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String, HostingError>>;

    /// Opens one Space by address so a committed Membership can enter it.
    fn ensure_space_open<'a>(&'a self, address: &'a str)
    -> BoxFuture<'a, Result<(), HostingError>>;

    /// Fans a disabled Account out to every live Space so their Runs stop.
    fn notify_account_frozen(&self, account: Id) -> BoxFuture<'_, Result<(), HostingError>>;

    /// Broadcasts one committed Session revocation to its Spaces.
    fn notify_revoked_sessions<'a>(
        &'a self,
        space_ids: &'a [Id],
        revoked: &'a SessionRevocation,
        stop_work: bool,
    ) -> BoxFuture<'a, Result<(), HostingError>>;

    /// Appends the secret-free invitation notice a committed change requires.
    fn record_invitation_changed<'a>(
        &'a self,
        space_id: Id,
        caller: Id,
        command: &'a str,
    ) -> BoxFuture<'a, ()>;

    /// Returns the per-Space in-process directory sync lock.
    fn directory_sync_lock(&self, space_id: Id) -> BoxFuture<'_, Arc<tokio::sync::Mutex<()>>>;

    /// Clears one Space's pending directory sync mark after a successful sync.
    fn clear_directory_sync_pending(&self, space_id: Id);
}
