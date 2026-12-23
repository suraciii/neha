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

pub use neha::seam::{ComputeUsageDebit, UsageDebit};

use super::store::{HostModelRecord, HostProviderRecord, SessionRevocation};
use super::{HostAccount, HostSession, HostSpace, HostingError};

/// A boxed, sendable future, as the seam needs for object-safe async methods.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// One published Deployment catalog plus the credit gate the Space applies.
#[derive(Clone, Debug, Default)]
pub struct DeploymentCatalog {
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
    /// The Deployment's hosted web search configuration and key presence.
    ///
    /// The key itself stays sealed in the Control Plane store; this view only
    /// states whether one is stored or reusable.
    pub web_search: neha::surface::WebSearchConfigView,
}

/// One resolved Deployment hosted standalone search backend, with its
/// transiently unsealed API key.
#[derive(Clone)]
pub struct ResolvedDeploymentWebSearch {
    /// The dedicated backend this runtime calls.
    pub provider: neha::surface::WebSearchProviderKind,
    /// The upstream search backend's base address.
    pub base_url: String,
    /// The unsealed upstream API key, held only in memory for one call.
    pub api_key: String,
    /// The backend name the usage ledger snapshots.
    pub provider_name: String,
    /// The Operator's published per-1,000-call price in micro-USD, when set.
    pub price_per_1k_micro_usd: Option<u64>,
}

/// One resolved Deployment Model with its transiently unsealed upstream key.
#[derive(Clone, Debug)]
pub struct ResolvedDeploymentModel {
    /// The Provider the Model belongs to.
    pub provider: HostProviderRecord,
    /// The resolved Model.
    pub model: HostModelRecord,
    /// Unsealed upstream API key, held only in memory for one Run.
    pub api_key: String,
}

impl std::fmt::Debug for ResolvedDeploymentWebSearch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResolvedDeploymentWebSearch")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("provider_name", &self.provider_name)
            .field("price_per_1k_micro_usd", &self.price_per_1k_micro_usd)
            .finish()
    }
}

/// The live-Space operations the Control Plane asks of a running Deployment.
///
/// The deployment runtime installs itself behind this trait once it exists; the
/// Control Plane calls it for the few identity and directory decisions whose
/// authority comes from a Space Record. No method names a server type.
pub trait SpaceControl: Send + Sync {
    /// Reconciles one Space directory from its live Record or durable backend.
    fn sync_space_id(&self, space_id: Id) -> BoxFuture<'_, Result<(), HostingError>>;

    /// Ensures the SingleOrigin default Space exists and returns it.
    fn ensure_default_space<'a>(
        &'a self,
        account: &'a HostAccount,
    ) -> BoxFuture<'a, Result<HostSpace, HostingError>>;

    /// Ensures the SingleOrigin default Space exists and returns it, naming a
    /// brand-new Local Space with the caller's name when it is usable.
    fn ensure_default_space_named<'a>(
        &'a self,
        account: &'a HostAccount,
        requested_name: Option<&'a str>,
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

    /// Enters one Space through an accepted invitation, carrying its landing
    /// target and inviter so the target authority can be granted once the
    /// Membership is provisioned.
    #[allow(clippy::too_many_arguments)]
    fn enter_space_from_invitation<'a>(
        &'a self,
        account: &'a HostAccount,
        session: &'a HostSession,
        space_id: Id,
        display_name: Option<&'a str>,
        _invitation_id: Option<Id>,
        _landing_kind: Option<&'a str>,
        _landing_id: Option<Id>,
        _inviter_subject: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String, HostingError>> {
        self.enter_space_named(account, session, space_id, display_name)
    }

    /// Reads the readable title of one Board or Group landing target in a cold
    /// or warm Space, returning `None` when it was deleted or is unreadable.
    fn invitation_landing_title<'a>(
        &'a self,
        _space_id: Id,
        _landing_kind: &'a str,
        _landing_id: Id,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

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

    /// Wakes every open Space in `space_ids` after a Hosting billing or credit
    /// change so running Hosted Computers re-check admission immediately.
    fn notify_compute_policy_changed<'a>(&'a self, space_ids: &'a [Id]) -> BoxFuture<'a, ()>;
}
