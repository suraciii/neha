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

pub use protocol::{
    AuthorizeRequest, GitHubEndpoints, IdTokenRules, Identity, OidcEndpoints, ProtocolError,
    TokenSet, authorize_url, build_client, discover, exchange_code, github_authorize_url,
    github_exchange_code, github_primary_verified_email, github_user, pkce_pair, random_token,
    verify_id_token,
};

/// The transport one deployment's external sign-ins share.
///
/// Present only when the deployment configures at least one provider, so the
/// no-provider case costs nothing and cannot reach the network by accident.
pub struct ExternalSignIn {
    client: reqwest::Client,
    egress: neha_net::net::SecurityPolicy,
}

impl ExternalSignIn {
    /// Builds the transport when `[auth]` names any provider.
    ///
    /// A provider the Operator configured must be usable: a client the outbound
    /// policy refuses fails the start instead of leaving every sign-in to fail
    /// at run time.
    pub fn new(
        auth: &neha::config::AuthConfig,
        security: neha_net::net::SecurityPolicy,
    ) -> Result<Option<Self>, String> {
        if auth.providers.is_empty() {
            return Ok(None);
        }
        let mut egress = security;
        // A unit test starts the deployment with an identity provider on
        // loopback, so the test build admits it the way a Local deployment's
        // own machine does.
        egress.allow_private_endpoints |= cfg!(test);
        let Some(client) = build_client(&egress) else {
            return Err(
                "a configured identity provider needs an outbound client, and the deployment's \
                 outbound policy built none; check NEHA_OUTBOUND_PROXY and NEHA_OUTBOUND_ALLOWLIST"
                    .to_owned(),
            );
        };
        Ok(Some(Self { client, egress }))
    }

    /// The one client every provider request uses.
    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    /// The outbound policy the client already enforces, for the request-time
    /// checks that a resolved URL still needs.
    pub fn egress(&self) -> &neha_net::net::SecurityPolicy {
        &self.egress
    }
}

/// One browser authorization in flight.
///
/// The browser carries only the `state` value; everything else stays in the
/// deployment's transient authentication state, which follows the Cluster rule
/// that a ceremony survives a replica failover.
///
/// It carries no derived `Debug`: the PKCE verifier and the browser binding are
/// exactly what a log line must never hold, so its `Debug` names the fields and
/// prints fixed placeholders instead.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct PendingSignIn {
    /// The provider this authorization belongs to.
    pub provider_id: String,
    /// The digest of the secret bound to the browser that started it.
    pub binding: String,
    /// The PKCE verifier the token request must present.
    pub verifier: String,
    /// The OIDC nonce the `id_token` must repeat.
    pub nonce: Option<String>,
    /// The same-origin path to return to after a successful sign-in.
    pub return_to: Option<String>,
    /// An Account invitation token to redeem with the new Account.
    pub invite: Option<String>,
    /// A Space invitation token to redeem with the new Account.
    pub space_invite: Option<String>,
    /// The signed-in Account adding this identity, when the ceremony links one
    /// rather than signing in.
    pub link_account_id: Option<String>,
    /// The Session that Account held when it started, so a later Session on the
    /// same Account cannot finish the ceremony.
    pub link_session_id: Option<String>,
}

impl std::fmt::Debug for PendingSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingSignIn")
            .field("provider_id", &self.provider_id)
            .field("binding", &"<redacted>")
            .field("verifier", &"<redacted>")
            .field("nonce", &self.nonce.as_ref().map(|_| "<redacted>"))
            .field("return_to", &self.return_to.as_ref().map(|_| "<redacted>"))
            .field("invite", &self.invite.as_ref().map(|_| "<redacted>"))
            .field(
                "space_invite",
                &self.space_invite.as_ref().map(|_| "<redacted>"),
            )
            .field("link_account_id", &self.link_account_id)
            .field("link_session_id", &self.link_session_id)
            .finish()
    }
}

/// One provider answer waiting to be confirmed by the signed-in browser.
///
/// The provider's redirect is a cross-site navigation, and the Host Session
/// cookie is `SameSite=Strict`, so the callback cannot read it. The proved
/// identity therefore waits here for one same-origin request from the browser
/// that started the link, which is the only place the Session is verified.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct PendingLink {
    /// The Account that started the link.
    pub account_id: String,
    /// The Session that started it.
    pub session_id: String,
    /// The provider the identity came from.
    pub provider_id: String,
    /// The provider's stable subject.
    pub subject: String,
    /// The address the provider proved, when it proved one.
    pub email: Option<String>,
    /// Whether the provider explicitly asserted that `email` is verified.
    /// `trust_unverified_email` never sets this flag.
    #[serde(default)]
    pub email_verified: bool,
}

impl std::fmt::Debug for PendingLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingLink")
            .field("account_id", &self.account_id)
            .field("session_id", &self.session_id)
            .field("provider_id", &self.provider_id)
            // The provider's subject and the address it proved identify the
            // person, so a log line gets neither.
            .field("subject", &"<redacted>")
            .field("email", &self.email.as_ref().map(|_| "<redacted>"))
            .field("email_verified", &self.email_verified)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::config::{AuthConfig, ExternalProvider, ExternalProviderKind};
    use neha_net::net::SecurityPolicy;

    fn provider() -> ExternalProvider {
        ExternalProvider {
            id: "corp".to_owned(),
            kind: ExternalProviderKind::Oidc,
            display_name: "Corp".to_owned(),
            client_id: "client".to_owned(),
            client_secret: "secret".to_owned(),
            issuer: Some("https://idp.example".to_owned()),
            tenant: None,
            scopes: vec!["openid".to_owned()],
            allowed_email_domains: Vec::new(),
            allow_sign_up: None,
            trust_unverified_email: false,
            require_email: None,
        }
    }

    fn policy(proxy: Option<&str>) -> SecurityPolicy {
        SecurityPolicy {
            allow_private_endpoints: false,
            outbound_proxy: proxy.map(std::sync::Arc::from),
            ..SecurityPolicy::default()
        }
    }

    #[test]
    fn a_deployment_without_a_provider_builds_no_transport() {
        assert!(
            ExternalSignIn::new(&AuthConfig::default(), policy(None))
                .expect("an empty list is fine")
                .is_none()
        );
    }

    #[test]
    fn a_provider_the_outbound_policy_cannot_reach_fails_the_start() {
        let auth = AuthConfig {
            password_login: true,
            providers: vec![provider()],
            ..AuthConfig::default()
        };
        // A proxy the client cannot parse leaves no way to reach the provider,
        // and the store must not start pretending none was configured.
        let refused = ExternalSignIn::new(&auth, policy(Some("not a proxy address")));
        let message = refused.err().expect("a refused start");
        assert!(message.contains("NEHA_OUTBOUND_PROXY"), "{message}");
    }

    #[test]
    fn legacy_pending_link_json_without_email_verified_defaults_to_false() {
        let raw = r#"{
            "account_id": "acc-1",
            "session_id": "sess-1",
            "provider_id": "github",
            "subject": "sub-1",
            "email": "alice@example.com"
        }"#;
        let parsed: PendingLink = serde_json::from_str(raw).expect("legacy PendingLink JSON");
        assert!(!parsed.email_verified);
        assert_eq!(parsed.email.as_deref(), Some("alice@example.com"));
    }
}
