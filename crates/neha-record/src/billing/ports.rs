//! The narrow Control Plane and Worker manager ports the billing rules
//! call: the billing notifier, the subject resolver, the Deployment Model
//! catalog seam, and the Hosted Compute pricing seam.

use neha::id::Id;
use neha::surface::{AccountCreditSummary, WebSearchConfigView};
use neha::usage::ComputePolicy;

use super::{ComputeUsageDebit, DeploymentUsageDebit, QuotaRefusal, ReservationGuard};
use crate::state::{ModelView, ProviderView};

/// A boxed, sendable future returned by Control Plane seam calls.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Resolves a Space-local User identifier to the pairwise delegated subject
/// that names that User's Account on the Control Plane.
pub trait SubjectResolver: Send + Sync {
    /// Returns the delegated pairwise subject for `user_id`, when known.
    ///
    /// Storage or lookup failures return `Err` so callers fail closed on
    /// admission and defer debits instead of mistaking an error for an unbound
    /// local User.
    fn subject_for_user(&self, user_id: Id) -> BoxFuture<'_, Result<Option<String>, String>>;
}

/// The narrow billing port a Space runtime implements so Model debits can
/// wake running Hosted Computers without coupling the domain to the Worker
/// manager.
pub trait BillingNotifier: Send + Sync {
    /// Wakes the manager to re-check every running Hosted Computer.
    fn notify_billing_change(&self);

    /// Wakes the manager to re-check one owner's running Hosted Computers.
    fn notify_owner_billing_change(&self, owner: Id);
}

/// Read-only Deployment hosted Provider and Model catalog visible to one User
/// inside one Space.
#[derive(Clone, Debug, Default)]
pub struct DeploymentModelCatalog {
    /// Enabled Deployment Providers with at least one published Model.
    pub providers: Vec<ProviderView>,
    /// Published Deployment Models available to this Deployment.
    pub models: Vec<ModelView>,
    /// Operator's recommended default Deployment Model, when configured and usable.
    pub default_model_id: Option<Id>,
    /// Whether the requesting Account currently has positive, unsuspended,
    /// unpaused Deployment credit (gates automatic fallback to
    /// `default_model_id` when no Space default exists).
    pub funded: bool,
    /// Whether the requesting Account has ever received Deployment credit or
    /// been explicitly suspended (so an exhausted, suspended, or paused
    /// Account still surfaces its quota refusal rather than claiming the Space
    /// has no default Model).
    pub ever_funded: bool,
    /// The Deployment's hosted web search configuration.
    ///
    /// It carries no secret: the key stays sealed in the Control Plane store
    /// and is read only through [`DelegatedModels::resolve_web_search_runtime`].
    pub web_search: neha::surface::WebSearchConfigView,
}

impl DeploymentModelCatalog {
    /// Returns whether the catalog's recommended default Model is a Free (`$0`)
    /// Deployment Model.
    ///
    /// When `default_is_free()` is true and `funded` is false, the Account was
    /// eligible to use the Free default until the Operator paused managed
    /// Models (or suspended the Account), so preflight must still resolve
    /// Deployment scope to surface `DeploymentPaused` instead of claiming the
    /// Space has no default Model.
    pub fn default_is_free(&self) -> bool {
        self.default_model_id
            .and_then(|id| self.models.iter().find(|model| model.id == id))
            .is_some_and(|model| {
                model
                    .pricing
                    .as_ref()
                    .is_some_and(neha::usage::ModelPricing::is_free)
            })
    }
}

/// Resolved Deployment hosted web search runtime held only in memory for one call.
#[derive(Clone)]
pub struct DeploymentWebSearchRuntime {
    /// The deterministic sentinel Provider identifier the usage ledger records.
    pub provider_id: Id,
    /// The dedicated backend this runtime calls.
    pub provider: neha::surface::WebSearchProviderKind,
    /// The backend name the usage ledger snapshots, such as `"DeepSeek Search"`.
    pub provider_name: String,
    /// The backend's base address.
    pub base_url: String,
    /// The unsealed API key held transiently in memory.
    pub api_key: String,
    /// The per-1,000-call price in micro-USD the operator published, when any.
    pub price_per_1k_micro_usd: Option<u64>,
}

impl std::fmt::Debug for DeploymentWebSearchRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DeploymentWebSearchRuntime")
            .field("provider_id", &self.provider_id)
            .field("provider", &self.provider)
            .field("provider_name", &self.provider_name)
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("price_per_1k_micro_usd", &self.price_per_1k_micro_usd)
            .finish()
    }
}

/// The Deployment's admitted hosted standalone web search backend, without its
/// secret key.
///
/// A planning step reads this to know which concrete backend the Deployment
/// admits without unsealing the key; a call that runs resolves the key through
/// [`DelegatedModels::resolve_web_search_runtime`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeploymentWebSearchSupply {
    /// The concrete backend this supply serves.
    pub provider: neha::surface::WebSearchProviderKind,
    /// The backend's base address, used for the Space's in-memory cooldown
    /// rules.
    pub base_url: String,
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

/// Control Plane seam for Deployment hosted Models and Account credit balances.
pub trait DelegatedModels: Send + Sync {
    /// Returns published Deployment Providers, Models, and the recommended
    /// default, plus funding flags for the Account identified by `subject`.
    fn catalog(
        &self,
        space_id: Id,
        subject: Option<String>,
    ) -> BoxFuture<'_, Result<DeploymentModelCatalog, String>>;

    /// Resolves one published Deployment Model with its unsealed upstream key for a Run.
    fn resolve_runtime(
        &self,
        space_id: Id,
        model_id: Id,
    ) -> BoxFuture<'_, Result<Option<DeploymentModelRuntime>, String>>;

    /// Reads the Deployment's hosted web search configuration for planning.
    ///
    /// The view states the configured mode and backend plus whether a key is
    /// stored or reusable; it carries no secret and does not read the Model
    /// catalog.
    fn web_search_config(&self) -> BoxFuture<'_, Result<WebSearchConfigView, String>> {
        Box::pin(async { Ok(WebSearchConfigView::automatic()) })
    }

    /// Resolves the Deployment's hosted standalone web search backend, when
    /// one is configured and usable for the Account identified by `subject`.
    ///
    /// Admission is decided before any sealed key is opened; a caller that only
    /// needs the routing policy asks [`Self::web_search_supply`] instead.
    fn resolve_web_search_runtime(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<DeploymentWebSearchRuntime>, String>> {
        Box::pin(async { Ok(None) })
    }

    /// Decides whether the Deployment admits a hosted standalone web search
    /// supply for the Space and Account identified by `subject`, without
    /// opening its sealed key.
    ///
    /// The pause, suspension, credit, configured-backend, and key-existence
    /// admission is the same one [`Self::resolve_web_search_runtime`] applies.
    fn web_search_supply(
        &self,
        _space_id: Id,
        _subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<DeploymentWebSearchSupply>, String>> {
        Box::pin(async { Ok(None) })
    }

    /// Reads the current Deployment credit balance for the Account identified
    /// by `subject`, or `None` when Deployment hosted billing is inactive.
    fn account_credit(
        &self,
        space_id: Id,
        subject: Option<String>,
    ) -> BoxFuture<'_, Result<Option<AccountCreditSummary>, String>>;

    /// Records one Deployment Model call idempotently and debits the paying Account's balance.
    fn record_debit(&self, debit: DeploymentUsageDebit) -> BoxFuture<'_, Result<(), String>>;

    /// Reads this Space's effective Hosted Compute rate and global pause state.
    ///
    /// The default answers Free for a deployment seam that predates Hosted
    /// Compute; a real Control Plane overrides it.
    fn compute_policy(&self, _space_id: Id) -> BoxFuture<'_, Result<ComputePolicy, String>> {
        Box::pin(async { Ok(ComputePolicy::free()) })
    }

    /// Records one Hosted Compute slice idempotently, debits the Computer
    /// owner's Account balance, and returns that Account's balance after it.
    fn record_compute_debit(
        &self,
        _debit: ComputeUsageDebit,
    ) -> BoxFuture<'_, Result<AccountCreditSummary, String>> {
        Box::pin(async { Err("this Deployment does not account Hosted Compute".to_owned()) })
    }

    /// Checks or reserves Deployment credit in an Account-wide reservation pool
    /// shared across Spaces hosted in this process.
    ///
    /// Returns `None` when the seam does not manage reservations itself,
    /// letting the caller fall back to its Space-local `QuotaReservations`.
    fn check_or_reserve_credit(
        &self,
        _space_id: Id,
        _subject: Option<String>,
        _budget: neha::billing::DeploymentBudget,
        _reserve_micro_usd: Option<u64>,
    ) -> BoxFuture<'_, Option<Result<Option<ReservationGuard>, QuotaRefusal>>> {
        Box::pin(async { None })
    }
}
