//! Control Plane seams implemented by Hosting and consumed by a Space.
//!
//! Every trait and transfer type here is free of the Space HTTP server,
//! commands, Run queue, and Hosting internals so billing, metering, identity,
//! and storage backends depend only on these narrow contracts.

use axum::http::StatusCode;
use neha::id::Id;
use neha_space_api::directory::{
    DepartureImpact, SpaceDirectoryInvitation, SpaceDirectoryInvitationCreated,
    SpaceDirectoryMember,
};
use neha_space_api::identity::Account;

use crate::error::ApiError;

/// The issuer name a Space writes beside a pairwise subject.
pub const DELEGATED_ISSUER: &str = "neha-host";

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
    /// The external chat channel that authenticated this Session, when one
    /// did. A browser, desktop, CLI, or voice Session leaves it `None`; only
    /// the channel inbound path sets it, from the connection's kind.
    pub channel_kind: Option<neha::record::MessageSourceChannel>,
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
    ///
    /// The answer is the authoritative liveness proof for request
    /// authentication: an implementation returns `Some` only when the
    /// credential, its root Host Session, the Account, the Space, and the
    /// Membership are all live. A revoked credential, a departed Member, a
    /// disabled Space, or an unresolved token returns `None` (fail closed).
    /// Answers are never cached across calls.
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

    /// Returns the public Push Relay base URL this Space advertises through
    /// `GET /api/push`, when its deployment offers one.
    ///
    /// The default answer is `None` so a standalone test Space keeps its
    /// existing response shape and only a Deployment with a Push Relay.
    fn push_relay_url<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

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

    /// Returns whether this Deployment offers direct (named-recipient) Space
    /// invitations. A Space built without a Control Plane answers false.
    fn direct_invitations_enabled<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }

    /// Returns the client installers this Deployment distributes, or `None`
    /// when its browser client should offer only the official releases page.
    ///
    /// A Space answers from its Control Plane rather than from its own
    /// configuration: only the Control Plane knows the Operator's distribution
    /// plan, and a Space page never calls the Control Plane's own endpoints.
    fn client_downloads<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<neha::client_downloads::ClientDownloadsConfig>, String>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns whether the Operator turned every native download off.
    fn client_downloads_disabled<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<bool>, String>> {
        Box::pin(async { Ok(None) })
    }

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

pub use neha::seam::{
    ComputeUsageDebit, DEFAULT_SPACE_INVITATION_MAX_USES, DelegatedCredentialSource,
    DeploymentUsageDebit, SessionClient, UsageDebit,
};
pub use neha_record::billing::{
    BoxFuture, DelegatedModels, DeploymentModelCatalog, DeploymentModelRuntime,
    HostedComputePricing,
};

/// The Deployment's effective plugin settings and OAuth clients.
///
/// The Control Plane owns this data, so every Space reads it through
/// [`DeploymentPlugins`] instead of keeping its own copy. The value is one
/// snapshot: a command reads it once, so one command cannot see half of an
/// Operator's change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeploymentPluginSnapshot {
    /// The effective plugin sources, indexes, visibility, and discovery policy.
    pub plugins: crate::config::PluginsConfig,
    /// The effective Deployment OAuth clients, with their secrets when one is
    /// configured.
    pub oauth_clients: Vec<crate::config::OAuthClientConfig>,
    /// Optional domain allowlist for new remote MCP server URLs.
    pub allowed_mcp_domains: Vec<String>,
}

impl DeploymentPluginSnapshot {
    /// Returns the snapshot a Space uses when no Control Plane is installed.
    ///
    /// A directly opened Space, or a unit test, reads the values its startup
    /// configuration loaded. A Hosted Space reads the Control Plane's current
    /// values instead.
    #[must_use]
    pub fn from_config(config: &crate::config::SpaceConfig) -> Self {
        Self {
            plugins: config.plugins.clone(),
            oauth_clients: config.mcp.oauth_clients.clone(),
            allowed_mcp_domains: config.mcp.allowed_domains.clone(),
        }
    }
}

/// The Control Plane seam that serves a Deployment's plugin settings.
///
/// A Space calls [`DeploymentPlugins::snapshot`] at each command, Run, and App
/// dispatch entry, so an Operator's Console change applies without reopening
/// the Space. A Deployment built without a Control Plane does not install the
/// seam and the Space reads its startup configuration instead.
pub trait DeploymentPlugins: Send + Sync {
    /// Reads the Deployment's current plugin settings and OAuth clients.
    ///
    /// # Errors
    ///
    /// Returns a message when the settings cannot be read. The caller decides
    /// whether to refuse the operation or report it.
    fn snapshot<'a>(&'a self) -> BoxFuture<'a, Result<DeploymentPluginSnapshot, String>>;
}

/// Reads the current Deployment snapshot, or the Space's startup configuration
/// when no Control Plane seam is installed.
///
/// # Errors
///
/// Returns an internal API error when an installed Control Plane cannot read
/// its settings.
pub async fn deployment_plugin_snapshot(
    seam: Option<&std::sync::Arc<dyn DeploymentPlugins>>,
    config: &crate::config::SpaceConfig,
) -> Result<DeploymentPluginSnapshot, ApiError> {
    match seam {
        Some(seam) => seam.snapshot().await.map_err(|message| {
            ApiError::internal(format!(
                "the deployment plugin settings could not be read: {message}"
            ))
        }),
        None => Ok(DeploymentPluginSnapshot::from_config(config)),
    }
}

/// The Control Plane / Deployment seam serving the effective feature flag rule set.
///
/// Reads are synchronous and lock-free so Command handlers, channels, and Run
/// startup pay zero async I/O overhead. A directly opened Space without a
/// Hosting seam falls back to `SpaceConfig.features`.
pub trait DeploymentFlags: Send + Sync {
    /// Returns the deployment's current effective feature flag ruleset.
    fn ruleset(&self) -> std::sync::Arc<neha::flags::FlagRuleSet>;
}

/// Static [`DeploymentFlags`] backed by an immutable startup ruleset.
#[derive(Clone, Debug)]
pub struct StaticDeploymentFlags(std::sync::Arc<neha::flags::FlagRuleSet>);

impl StaticDeploymentFlags {
    /// Wraps one startup ruleset.
    #[must_use]
    pub fn new(ruleset: neha::flags::FlagRuleSet) -> Self {
        Self(std::sync::Arc::new(ruleset))
    }
}

impl DeploymentFlags for StaticDeploymentFlags {
    fn ruleset(&self) -> std::sync::Arc<neha::flags::FlagRuleSet> {
        std::sync::Arc::clone(&self.0)
    }
}

/// Resolves the effective feature flag ruleset for one Space.
///
/// Under a Hosting deployment, the [`DeploymentFlags`] seam is the single
/// authoritative source (matching [`deployment_plugin_snapshot`]). A directly
/// opened Space without a Hosting seam falls back to `config.features`.
#[must_use]
pub fn effective_flag_ruleset(
    seam: Option<&std::sync::Arc<dyn DeploymentFlags>>,
    config: &crate::config::SpaceConfig,
) -> std::sync::Arc<neha::flags::FlagRuleSet> {
    match seam {
        Some(seam) => seam.ruleset(),
        None => std::sync::Arc::new(config.features.clone()),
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
        landing_kind: Option<&'a str>,
        landing_id: Option<Id>,
        request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitationCreated, SpaceDirectoryError>>;

    /// Returns one invitation's secret-free metadata and whether the caller may
    /// manage it, for any active Member of its Space.
    fn invitation_status<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _invitation_id: Id,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitation, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    /// Re-derives one pending link invitation's shareable URL for its creator
    /// or a Space Owner/Admin.
    fn invitation_url<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _invitation_id: Id,
    ) -> BoxFuture<'a, Result<String, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    /// Creates one link invitation on behalf of a delegated subject and returns
    /// only its secret-free metadata.
    #[allow(clippy::too_many_arguments)]
    fn create_invitation_for_subject<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_subject: &'a str,
        _label: Option<&'a str>,
        _max_uses: u32,
        _landing_kind: Option<&'a str>,
        _landing_id: Option<Id>,
        _request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitation, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    /// Re-derives one pending link invitation's URL on behalf of a delegated
    /// subject.
    fn invitation_url_for_subject<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_subject: &'a str,
        _invitation_id: Id,
    ) -> BoxFuture<'a, Result<String, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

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

    fn invitations<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryInvitation>, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    #[allow(clippy::too_many_arguments)]
    fn create_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _label: Option<&'a str>,
        _max_uses: u32,
        _recipient: Option<&'a str>,
        _landing_kind: Option<&'a str>,
        _landing_id: Option<Id>,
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

/// Test-only seams re-exported to integration fixtures.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use neha::id::Id;

    use super::{
        BoxFuture, DelegatedCredentialSource, DelegatedIdentity, DelegatedSignIn, SessionAuthority,
    };

    pub use super::UnavailableSpaceDirectory as TestSpaceDirectory;

    #[derive(Clone)]
    struct TestSession {
        space_id: String,
        token: String,
        identity: DelegatedIdentity,
    }

    static TEST_SESSIONS: std::sync::LazyLock<Mutex<HashMap<Id, TestSession>>> =
        std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

    /// An in-memory Control Plane Session authority for integration fixtures.
    #[derive(Default)]
    pub struct TestSessionAuthority;

    impl TestSessionAuthority {
        pub(crate) fn add(space_id: String, token: String, identity: DelegatedIdentity) -> Id {
            let id = identity.host_session_id;
            TEST_SESSIONS
                .lock()
                .expect("test Session authority")
                .insert(
                    id,
                    TestSession {
                        space_id,
                        token,
                        identity,
                    },
                );
            id
        }
    }

    impl SessionAuthority for TestSessionAuthority {
        fn session_cookie_name(&self, _space_id: &str) -> String {
            "neha_test_session".to_owned()
        }

        fn resolve_token<'a>(
            &'a self,
            space_id: &'a str,
            token: &'a str,
        ) -> BoxFuture<'a, Result<Option<DelegatedIdentity>, String>> {
            // The map holds only live Sessions; every revocation removes its
            // entry, so a hit is this test authority's liveness proof.
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .values()
                    .find(|session| session.space_id == space_id && session.token == token)
                    .map(|session| session.identity.clone()))
            })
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
            space_id: &'a str,
            subject: &'a str,
        ) -> BoxFuture<'a, Result<Vec<Id>, String>> {
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .iter()
                    .filter(|(_, session)| {
                        session.space_id == space_id && session.identity.subject == subject
                    })
                    .map(|(id, _)| *id)
                    .collect())
            })
        }

        fn all_live_sessions<'a>(
            &'a self,
            space_id: &'a str,
        ) -> BoxFuture<'a, Result<Vec<Id>, String>> {
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .iter()
                    .filter(|(_, session)| session.space_id == space_id)
                    .map(|(id, _)| *id)
                    .collect())
            })
        }

        fn space_session_active<'a>(
            &'a self,
            space_id: &'a str,
            subject: &'a str,
            host_session_id: Id,
            _source: DelegatedCredentialSource,
        ) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async move {
                Ok(TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .get(&host_session_id)
                    .is_some_and(|session| {
                        session.space_id == space_id && session.identity.subject == subject
                    }))
            })
        }

        fn member_active<'a>(
            &'a self,
            _space_id: &'a str,
            _subject: &'a str,
        ) -> BoxFuture<'a, Result<bool, String>> {
            Box::pin(async { Ok(true) })
        }

        fn requires_delegated_subject(&self) -> bool {
            false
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

        fn revoke_session<'a>(&'a self, session: Id) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                TEST_SESSIONS
                    .lock()
                    .expect("test Session authority")
                    .remove(&session);
                Ok(())
            })
        }

        fn revoke_space_session<'a>(
            &'a self,
            _space_id: &'a str,
            host_session_id: Id,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move { self.revoke_session(host_session_id).await })
        }

        fn revoke_all<'a>(
            &'a self,
            subject: &'a str,
            caller: Id,
        ) -> BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
            Box::pin(async move {
                let mut sessions = TEST_SESSIONS.lock().expect("test Session authority");
                let Some(caller_session) = sessions.get(&caller) else {
                    return Ok(None);
                };
                let space_id = caller_session.space_id.clone();
                let revoked: Vec<Id> = sessions
                    .iter()
                    .filter(|(_, session)| {
                        session.space_id == space_id && session.identity.subject == subject
                    })
                    .map(|(id, _)| *id)
                    .collect();
                sessions.retain(|_, session| {
                    session.space_id != space_id || session.identity.subject != subject
                });
                Ok(Some(revoked))
            })
        }
    }
}
