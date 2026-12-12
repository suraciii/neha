//! External sign-in with an OpenID Connect provider or GitHub.
//!
//! This layer speaks the protocol only. It discovers an issuer, builds the
//! browser's authorization URL, exchanges an authorization code for tokens,
//! verifies an `id_token`, and reads the GitHub profile and email endpoints an
//! OAuth 2.0 (non-OIDC) sign-in needs.
//!
//! It owns no policy: which providers exist, which emails are acceptable, how
//! an identity maps to an Account, and where the browser is sent afterwards all
//! belong to the hosting routes that call it. The one piece of state it keeps
//! is the process-wide signing-key cache keyed by `jwks_uri` (one hour, with
//! one forced refresh when a token names an unknown key), which is why
//! [`protocol::verify_id_token`] can keep one signature for every caller instead
//! of threading a cache handle through the routes.

mod protocol;

pub(crate) use protocol::{
    AuthorizeRequest, GitHubEndpoints, IdTokenRules, Identity, OidcEndpoints, ProtocolError,
    TokenSet, authorize_url, build_client, discover, exchange_code, github_authorize_url,
    github_exchange_code, github_primary_verified_email, github_user, pkce_pair, random_token,
    verify_id_token,
};

/// The transport one deployment's external sign-ins share.
///
/// Present only when the deployment configures at least one provider, so the
/// no-provider case costs nothing and cannot reach the network by accident.
pub(crate) struct ExternalSignIn {
    client: reqwest::Client,
    egress: neha_space::net::SecurityPolicy,
}

impl ExternalSignIn {
    /// Builds the transport when `[auth]` names any provider.
    pub(crate) fn new(
        auth: &neha_space::config::AuthConfig,
        security: neha_space::net::SecurityPolicy,
    ) -> Option<Self> {
        if auth.providers.is_empty() {
            return None;
        }
        let mut egress = security;
        // A unit test starts the deployment with an identity provider on
        // loopback, so the test build admits it the way a Local deployment's
        // own machine does.
        egress.allow_private_endpoints |= cfg!(test);
        Some(Self {
            client: build_client(&egress)?,
            egress,
        })
    }

    /// The one client every provider request uses.
    pub(crate) fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// The outbound policy the client already enforces, for the request-time
    /// checks that a resolved URL still needs.
    pub(crate) fn egress(&self) -> &neha_space::net::SecurityPolicy {
        &self.egress
    }
}

/// One browser authorization in flight.
///
/// The browser carries only the `state` value; everything else stays in the
/// deployment's transient authentication state, which follows the Cluster rule
/// that a ceremony survives a replica failover.
///
/// It carries no `Debug`: the PKCE verifier and the browser binding are
/// exactly what a log line must never hold, so the type refuses to be printed.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct PendingSignIn {
    /// The provider this authorization belongs to.
    pub(crate) provider_id: String,
    /// The digest of the secret bound to the browser that started it.
    pub(crate) binding: String,
    /// The PKCE verifier the token request must present.
    pub(crate) verifier: String,
    /// The OIDC nonce the `id_token` must repeat.
    pub(crate) nonce: Option<String>,
    /// The same-origin path to return to after a successful sign-in.
    pub(crate) return_to: Option<String>,
    /// An Account invitation token to redeem with the new Account.
    pub(crate) invite: Option<String>,
    /// A Space invitation token to redeem with the new Account.
    pub(crate) space_invite: Option<String>,
    /// The signed-in Account adding this identity, when the ceremony links one
    /// rather than signing in.
    pub(crate) link_account_id: Option<String>,
    /// The Session that Account held when it started, so a later Session on the
    /// same Account cannot finish the ceremony.
    pub(crate) link_session_id: Option<String>,
}

/// One provider answer waiting to be confirmed by the signed-in browser.
///
/// The provider's redirect is a cross-site navigation, and the Host Session
/// cookie is `SameSite=Strict`, so the callback cannot read it. The proved
/// identity therefore waits here for one same-origin request from the browser
/// that started the link, which is the only place the Session is verified.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct PendingLink {
    /// The Account that started the link.
    pub(crate) account_id: String,
    /// The Session that started it.
    pub(crate) session_id: String,
    /// The provider the identity came from.
    pub(crate) provider_id: String,
    /// The provider's stable subject.
    pub(crate) subject: String,
    /// The address the provider proved, when it proved one.
    pub(crate) email: Option<String>,
}
