//! Control Plane seams implemented by Hosting and consumed by a Space.
//!
//! Every trait and transfer type here is free of the Space HTTP server,
//! commands, Run queue, and Hosting internals so billing, metering, identity,
//! and storage backends depend only on these narrow contracts.

use std::future::Future;
use std::pin::Pin;

use axum::http::StatusCode;
use neha::id::Id;
use neha::surface::SpaceCreditSummary;
use neha::usage::{ComputePolicy, Usage};
use neha_space_api::directory::{
    DepartureImpact, SpaceDirectoryInvitation, SpaceDirectoryInvitationCreated,
    SpaceDirectoryMember,
};
use neha_space_api::identity::Account;
use neha_space_api::state::{ModelView, ProviderView};

use crate::error::ApiError;

/// A boxed, sendable future returned by Control Plane seam calls.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The issuer name a Space writes beside a pairwise subject.
pub const DELEGATED_ISSUER: &str = "neha-host";

/// The default number of Accounts one Space invitation admits.
pub const DEFAULT_SPACE_INVITATION_MAX_USES: u32 = 1;

/// What the Control Plane knows about a signed-in Account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedIdentity {
    /// The Control Plane Account this Membership belongs to.
    pub host_account_id: Id,
    /// The opaque subject this Space uses for the Account.
    pub subject: String,
    /// The Account's display name, the first name its Membership takes.
    pub display_name: String,
    /// The Control Plane's session identifier.
    pub host_session_id: Id,
    /// The client kind recorded by the Control Plane Session.
    pub kind: String,
    /// The client name recorded by the Control Plane Session.
    pub name: String,
    /// When the Control Plane Session was created, in Unix microseconds.
    pub created_at: i64,
    /// When the Control Plane Session last acted, in Unix microseconds.
    pub last_seen: i64,
    /// Whether this request presented the Host Session or a derived Space Session.
    pub credential_source: DelegatedCredentialSource,
}

/// A handoff exchanged for the Host Session token it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedSignIn {
    /// The Host Session token the browser keeps in this Space's cookie.
    pub token: String,
    /// The Account behind the token.
    pub identity: DelegatedIdentity,
}

/// The client metadata a Control Plane Session records.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionClient {
    /// The kind of client, such as `browser` or `cli`.
    pub kind: String,
    /// The name the client gave itself, or empty.
    pub name: String,
}

impl SessionClient {
    /// A client of a known kind and name.
    pub fn new(kind: &str, name: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            name: name.to_owned(),
        }
    }
}

/// One signed-in client of an Account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// The Control Plane Session identifier, which the wire carries.
    pub id: Id,
    /// The kind of client that signed in.
    pub kind: String,
    /// The name the client gave itself, or empty.
    pub name: String,
    /// When the client signed in.
    pub created_at: i64,
    /// When the client last used its Session.
    pub last_seen: i64,
    /// The credential that admitted this Session.
    pub credential_source: Option<DelegatedCredentialSource>,
}

/// Which credential admitted a Space Session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DelegatedCredentialSource {
    /// The native Control Plane Bearer Session.
    HostSession,
    /// A browser credential derived by the one-time Space handoff.
    SpaceSession,
}

/// A token's Account and the Session it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authenticated {
    /// The Account.
    pub account: Account,
    /// The Session that signed it in.
    pub session: Session,
}

/// The narrow seam a Space uses to reach its Control Plane.
///
/// Every method is scoped to one Space by the caller; the Control Plane decides
/// whether an Account belongs here. A Space keeps no second Session authority.
pub trait SessionAuthority: Send + Sync {
    /// Returns the cookie name this Space uses for browser Sessions.
    fn session_cookie_name(&self, space_id: &str) -> String;

    /// Returns the Account a Session token names for this Space.
    fn resolve_token<'a>(
        &'a self,
        space_id: &'a str,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedIdentity>, String>>;

    /// Consumes a one-time handoff code and returns the Session token it carries.
    fn exchange_handoff<'a>(
        &'a self,
        space_id: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedSignIn>, String>>;

    /// Returns the live Control Plane Session identifiers for one Membership.
    fn live_sessions<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Id>, String>>;

    /// Returns every live Control Plane Session admitted to this Space.
    fn all_live_sessions<'a>(&'a self, space_id: &'a str)
    -> BoxFuture<'a, Result<Vec<Id>, String>>;

    /// Returns whether this Space's credential, its root Session, and the
    /// Account's Membership in this Space are all still live.
    fn space_session_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
        host_session_id: Id,
        source: DelegatedCredentialSource,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// Returns whether an Account still belongs to this Space, independently of
    /// any one Session.
    fn member_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>>;

    /// Whether a caller must have a projected subject before membership can be
    /// checked. Test authorities that never provision delegated identities
    /// override this to skip the projection lookup.
    fn requires_delegated_subject(&self) -> bool {
        true
    }

    /// Records that an admitted request used the Host Session.
    fn touch_session<'a>(&'a self, session: Id) -> BoxFuture<'a, Result<(), String>>;

    /// Returns the root origin a handoff must come from.
    fn root_origin<'a>(
        &'a self,
        space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>>;

    /// Returns the display name the directory gives this Space.
    fn space_name<'a>(&'a self, space_id: &'a str)
    -> BoxFuture<'a, Result<Option<String>, String>>;

    /// Ends one Host Session, and with it every Space it reached.
    fn revoke_session<'a>(&'a self, session: Id) -> BoxFuture<'a, Result<(), String>>;

    /// Ends one Host Session's credentials in this Space only.
    fn revoke_space_session<'a>(
        &'a self,
        space_id: &'a str,
        host_session_id: Id,
    ) -> BoxFuture<'a, Result<(), String>>;

    /// Ends every Session of one Account from one live caller.
    fn revoke_all<'a>(
        &'a self,
        subject: &'a str,
        caller: Id,
    ) -> BoxFuture<'a, Result<Option<Vec<Id>>, String>>;
}

/// The authority used by a directly opened runtime outside a Deployment.
///
/// Unified `neha serve` always supplies the Hosting Control Plane. This refusal
/// keeps the lower-level test/startup seam from becoming a second sign-in path.
#[cfg(not(any(test, feature = "test-support")))]
pub struct UnavailableSessionAuthority;

#[cfg(not(any(test, feature = "test-support")))]
impl SessionAuthority for UnavailableSessionAuthority {
    fn session_cookie_name(&self, _space_id: &str) -> String {
        "neha_session_unavailable".to_owned()
    }

    fn resolve_token<'a>(
        &'a self,
        _space_id: &'a str,
        _token: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedIdentity>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn exchange_handoff<'a>(
        &'a self,
        _space_id: &'a str,
        _code: &'a str,
    ) -> BoxFuture<'a, Result<Option<DelegatedSignIn>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn all_live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn space_session_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
        _host_session_id: Id,
        _source: DelegatedCredentialSource,
    ) -> BoxFuture<'a, Result<bool, String>> {
        // A direct start without the Control Plane cannot prove a delegated
        // Session is live, so it refuses rather than admitting one.
        Box::pin(async { Ok(false) })
    }

    fn member_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>> {
        // Without an authority there is no Membership proof to trust.
        Box::pin(async { Ok(false) })
    }

    fn requires_delegated_subject(&self) -> bool {
        true
    }

    fn touch_session<'a>(&'a self, _session: Id) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn root_origin<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn space_name<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn revoke_session<'a>(&'a self, _session: Id) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_space_session<'a>(
        &'a self,
        _space_id: &'a str,
        _host_session_id: Id,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_all<'a>(
        &'a self,
        _subject: &'a str,
        _caller: Id,
    ) -> BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
        Box::pin(async { Ok(None) })
    }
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

/// Idempotent usage debit written to the Control Plane after a Deployment Model call.
pub type DeploymentUsageDebit = UsageDebit;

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

/// A directory refusal translated to the Space API's status and error shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceDirectoryError {
    /// The HTTP status the Space returns.
    pub status: StatusCode,
    /// The stable API error code.
    pub code: &'static str,
    /// The human-readable refusal.
    pub message: String,
}

impl SpaceDirectoryError {
    /// Builds a directory refusal with an HTTP status and stable wire code.
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    /// The refusal for an object outside this Space or absent from its directory.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// The refusal for a caller whose session or Account is no longer active.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    /// The refusal for a caller who lacks the required authority.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// The refusal for a malformed request.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_argument", message)
    }

    /// The refusal for a committed change whose Space cleanup is pending.
    pub fn cleanup_pending(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "cleanup_pending", message)
    }

    /// A retryable failure after a Record command committed.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message)
    }
}

impl From<SpaceDirectoryError> for ApiError {
    fn from(error: SpaceDirectoryError) -> Self {
        let code = match error.status {
            StatusCode::BAD_REQUEST => neha::error::ErrorCode::InvalidArgument,
            StatusCode::UNAUTHORIZED => neha::error::ErrorCode::Unauthorized,
            StatusCode::FORBIDDEN => neha::error::ErrorCode::Forbidden,
            StatusCode::NOT_FOUND => neha::error::ErrorCode::NotFound,
            StatusCode::CONFLICT => neha::error::ErrorCode::Conflict,
            StatusCode::SERVICE_UNAVAILABLE => neha::error::ErrorCode::Unavailable,
            _ => neha::error::ErrorCode::Internal,
        };
        ApiError::new(error.status, code, error.message).with_wire_code(error.code)
    }
}

/// A held per-Space lock that serializes ownership transfers against concurrent
/// Membership departures across Host replicas.
pub struct SpaceTransferLock(Box<dyn std::any::Any + Send>);

impl SpaceTransferLock {
    /// Creates an opaque transfer lock guard from a backend-specific guard.
    pub fn new<T: Send + 'static>(guard: T) -> Self {
        Self(Box::new(guard))
    }

    /// Creates a no-op guard for runtimes outside Hosting.
    pub fn noop() -> Self {
        Self(Box::new(()))
    }

    /// Extracts the backend-specific guard inside Hosting.
    pub fn into_inner<T: Send + 'static>(self) -> Result<T, Self> {
        match self.0.downcast::<T>() {
            Ok(guard) => Ok(*guard),
            Err(other) => Err(Self(other)),
        }
    }
}

/// The narrow directory seam a delegated Space uses for Settings operations.
///
/// Every method is scoped to one Space. Implementations resolve the caller's
/// Host Account from its live Host Session, translate Space-local User ids
/// through `account_identities`, and refuse ids from any other Space.
pub trait SpaceDirectory: Send + Sync {
    /// Lists this Space's joined Members for any signed-in Member.
    fn space_members<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryMember>, SpaceDirectoryError>>;

    /// Previews one Member's removal for the Space Owner or an Admin.
    fn remove_impact<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>>;

    /// Removes one Member for the Space Owner or an Admin.
    fn remove_member<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Previews the caller's own departure.
    fn leave_impact<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>>;

    /// Ends the caller's Membership and derived credentials.
    fn leave_space<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Resets another Member's Authenticator under Operator authority.
    fn reset_authenticator<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Lists this Space's invitations for its Owner or an Admin.
    fn invitations<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryInvitation>, SpaceDirectoryError>>;

    /// Creates one Space invitation and returns its link once.
    ///
    /// A direct invitation names one `recipient` (normalized email or
    /// username) and admits only that Account; a link invitation has none.
    #[allow(clippy::too_many_arguments)]
    fn create_invitation<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        label: Option<&'a str>,
        max_uses: u32,
        recipient: Option<&'a str>,
        request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitationCreated, SpaceDirectoryError>>;

    /// Revokes one pending invitation in this Space.
    fn revoke_invitation<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        invitation_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Counts pending direct invitations addressed to the signed-in Account.
    ///
    /// The count is a badge hint: an Account that cannot open invitations yet
    /// reads zero rather than an error.
    fn received_invitation_count<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<u32, SpaceDirectoryError>> {
        Box::pin(async { Ok(0) })
    }

    /// Reconciles the Control Plane after a role or ownership Event commits.
    fn sync_record_directory<'a>(
        &'a self,
        space_id: &'a str,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Acquires the per-Space ownership-transfer serialization lock before
    /// verifying target Membership and committing `UserTransferred`.
    fn lock_space_transfer<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<SpaceTransferLock, SpaceDirectoryError>> {
        Box::pin(async { Ok(SpaceTransferLock::noop()) })
    }

    /// Reconciles the Control Plane after `UserTransferred` commits, upgrading
    /// the caller's held transfer lock into the directory lock on the same
    /// database transaction.
    fn sync_record_directory_locked<'a>(
        &'a self,
        space_id: &'a str,
        _lock: SpaceTransferLock,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        self.sync_record_directory(space_id)
    }

    /// Renames this Space under Space Owner authority and returns the saved name.
    fn rename_space<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _name: &'a str,
    ) -> BoxFuture<'a, Result<String, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    /// Best-effort read of whether the signed-in session belongs to a Deployment
    /// Operator. Returns `Ok(None)` outside Hosting.
    fn caller_is_operator<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Option<bool>, SpaceDirectoryError>> {
        Box::pin(async { Ok(None) })
    }
}

/// The directory refusal used by a directly opened runtime outside Hosting.
///
/// Unified `neha serve` always supplies the Hosting directory. Role sync stays
/// a no-op here so lower-level startup and command tests need no second
/// Control Plane implementation; every Settings route remains unavailable.
pub struct UnavailableSpaceDirectory;

impl SpaceDirectory for UnavailableSpaceDirectory {
    fn space_members<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryMember>, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn remove_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn remove_member<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn leave_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn leave_space<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn reset_authenticator<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn invitations<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryInvitation>, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn create_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _label: Option<&'a str>,
        _max_uses: u32,
        _recipient: Option<&'a str>,
        _request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitationCreated, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn received_invitation_count<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<u32, SpaceDirectoryError>> {
        Box::pin(async { Ok(0) })
    }

    fn revoke_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _invitation_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn sync_record_directory<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }
}
