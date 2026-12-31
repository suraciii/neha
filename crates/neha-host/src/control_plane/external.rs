//! Signing in through an external identity provider.
//!
//! One browser authorization is two requests: it starts here, leaves for the
//! provider, and comes back to the callback with a `code`. Everything the
//! callback needs to finish is held in the deployment's transient
//! authentication state, so a Cluster replica that did not serve the start can
//! serve the return.
//!
//! The policy lives here and nowhere else: which providers exist, which
//! addresses they admit, whether a verified provider address may sign in the
//! Account that already owns it, and whether a new Account is created. The
//! protocol layer underneath only speaks to the provider.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::config::{ExternalProvider, ExternalProviderKind};
use subtle::ConstantTimeEq as _;

use std::time::Duration;

use super::*;
use crate::oauth as protocol;
use crate::oauth::{
    AuthorizeRequest, GitHubEndpoints, IdTokenRules, Identity, OidcEndpoints, PendingLink,
    PendingSignIn, ProtocolError, TokenSet, authorize_url, discover, exchange_code,
    github_authorize_url, github_exchange_code, github_primary_verified_email, github_user,
    pkce_pair, random_token, verify_id_token,
};

/// How long a started authorization stays usable.
const PENDING_TTL: Duration = Duration::from_secs(600);

/// The transient-state kind one in-flight authorization lives under.
const PENDING_KIND: &str = "host-oauth";

/// The transient-state kind one proved link waits under.
const PENDING_LINK_KIND: &str = "host-oauth-link";

/// How long a proved link waits for its same-origin confirmation.
const PENDING_LINK_TTL: Duration = Duration::from_secs(120);

/// The fixed marker a redacted `Debug` field prints instead of its value.
const REDACTED: &str = "<redacted>";

/// The browser's query when it starts an external sign-in.
#[derive(Clone, Default)]
pub struct ExternalStart {
    /// The same-origin path to land on after a successful sign-in.
    pub return_to: Option<String>,
    /// An Account invitation token to redeem with a new Account.
    pub invite: Option<String>,
    /// A Space invitation token to redeem with a new Account.
    pub space_invite: Option<String>,
    /// The Account a link ceremony belongs to; a sign-in leaves it unset.
    pub link_account: Option<Id>,
    /// The Session that Account held when it started the link.
    pub link_session: Option<Id>,
}

impl std::fmt::Debug for ExternalStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalStart")
            // A `return_to` can carry a device code, so only its presence is
            // printable. The invitations are the way in and never leave this
            // type's own memory in a log line.
            .field("return_to", &self.return_to.as_ref().map(|_| REDACTED))
            .field("invite", &self.invite.as_ref().map(|_| REDACTED))
            .field(
                "space_invite",
                &self.space_invite.as_ref().map(|_| REDACTED),
            )
            .field("link_account", &self.link_account)
            .field("link_session", &self.link_session)
            .finish()
    }
}

/// The browser's query when the provider returns.
#[derive(Clone, Default)]
pub struct ExternalCallback {
    /// The one-time value this deployment issued.
    pub state: Option<String>,
    /// The authorization code the provider issued.
    pub code: Option<String>,
    /// The error the provider reported, when it refused.
    pub error: Option<String>,
}

impl std::fmt::Debug for ExternalCallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalCallback")
            // `state` is a one-time credential and `code` redeems one.
            .field("state", &self.state.as_ref().map(|_| REDACTED))
            .field("code", &self.code.as_ref().map(|_| REDACTED))
            .field("error", &self.error)
            .finish()
    }
}

/// Where the browser goes next, and the cookies that answer it.
#[derive(Clone)]
pub struct ExternalStep {
    /// One same-origin path, or one absolute provider or Space URL.
    pub location: String,
    /// The `Set-Cookie` values the response carries.
    pub cookies: Vec<String>,
}

/// The outcome of confirming one pending external identity link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletedIdentityLink {
    /// The provider the new link signs in through.
    pub provider_id: String,
    /// Whether this link transitioned the Account's email to verified.
    pub verified_email: bool,
}

/// One external identity linked to an Account, resolved against the
/// configured provider for presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedIdentity {
    /// The link's identifier.
    pub id: Id,
    /// The provider this identity belongs to.
    pub provider_id: String,
    /// `google`, `github`, `microsoft`, or `oidc`.
    pub kind: String,
    /// The name the Account security page shows for the provider.
    pub display_name: String,
    /// The address the provider reported when the link was last used.
    pub email: Option<String>,
    /// When the link was made.
    pub created_at: i64,
}

impl std::fmt::Debug for ExternalStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalStep")
            // The location is a provider address carrying `state` and PKCE
            // challenges, or a same-origin path restoring an invitation in its
            // fragment; neither belongs in a log line.
            .field("location", &REDACTED)
            .field("cookies", &format_args!("{} redacted", self.cookies.len()))
            .finish()
    }
}

impl ExternalStep {
    /// A refusal that returns the browser to the page the sign-in started from.
    ///
    /// An invitation page explains a failed sign-in in place, so the User does
    /// not lose the invitation they were opening: the token rides back in the
    /// fragment, exactly as a successful sign-in restores it, which also keeps
    /// it out of every request log this redirect passes through.
    fn refused(
        secure: bool,
        reason: &str,
        page: &str,
        return_to: Option<&str>,
        fragment: Option<&str>,
    ) -> Self {
        let mut location = format!("{page}?oauth_error={reason}");
        if let Some(return_to) = return_to.filter(|value| is_safe_return_to(value)) {
            location.push_str("&return_to=");
            location.push_str(&urlencode(return_to));
        }
        if let Some(fragment) = fragment {
            location.push('#');
            location.push_str(fragment);
        }
        Self {
            location,
            cookies: vec![clear_binding_cookie(secure)],
        }
    }
}

/// The fragment that restores the invitation one sign-in carried, if any.
///
/// A Space invitation wins over an Account invitation, matching the page a
/// refusal returns the browser to.
fn invitation_fragment(space_invite: Option<&str>, invite: Option<&str>) -> Option<String> {
    space_invite.or(invite).map(urlencode)
}

/// The invitation page a sign-in returns to, keeping its approval code.
///
/// The invitation token stays in the fragment. A Desktop-started sign-in also
/// names its approval page, whose code rides in the query so the invitation
/// page can return there after accepting or recovering a display name.
fn invitation_page(space_invite: &str, return_to: Option<&str>) -> String {
    let fragment = format!("/space-invite#{}", urlencode(space_invite));
    let Some(code) = return_to.and_then(|value| value.strip_prefix("/device?code=")) else {
        return fragment;
    };
    if code.is_empty() || code.contains('&') || code.contains('#') || code.contains('?') {
        return fragment;
    }
    format!("/space-invite?device={code}#{}", urlencode(space_invite))
}

/// The page a refusal belongs to.
fn refusal_page(invite: Option<&str>, space_invite: Option<&str>) -> &'static str {
    if space_invite.is_some() {
        "/space-invite"
    } else if invite.is_some() {
        "/invite"
    } else {
        "/login"
    }
}

/// Reads the invitation metadata one external registration carries into its
/// Space entry, propagating storage failures before any commit.
async fn read_space_invitation_for_registration(
    store: &HostStore,
    space_invite: &str,
) -> Result<Option<HostSpaceInvitation>, &'static str> {
    store
        .space_invitation(space_invite)
        .await
        .map_err(|_| "failed")
}

impl ControlPlane {
    /// Refuses external sign-in on a deployment that cannot offer it.
    ///
    /// A Local deployment never serves these routes, so it answers the same
    /// `invalid_argument` every other Local-only refusal carries rather than
    /// claiming the provider does not exist.
    fn require_external_sign_in_supported(&self) -> Result<(), HostingError> {
        if self.proxy.deployment() == neha::deployment::DeploymentMode::Local {
            return Err(HostingError::Message(
                "a Local deployment does not offer external sign-in".to_owned(),
            ));
        }
        Ok(())
    }

    /// Whether the deployment admits a password sign-in.
    pub fn password_login(&self) -> bool {
        self.auth.password_login
    }

    /// Lists the external identities linked to one Account, oldest first,
    /// each resolved against the providers this deployment configures.
    ///
    /// A link whose provider was since removed still answers with the
    /// provider's stored identifier and the generic OIDC kind.
    pub async fn linked_identities(
        &self,
        account: Id,
    ) -> Result<Vec<LinkedIdentity>, HostingError> {
        let providers = self.external_providers();
        let identities = self.store.identities(account).await?;
        Ok(identities
            .into_iter()
            .map(|identity| {
                let provider = providers
                    .iter()
                    .find(|provider| provider.id == identity.provider_id);
                LinkedIdentity {
                    id: identity.id,
                    kind: provider
                        .map_or("oidc", |provider| provider_kind_name(provider.kind))
                        .to_owned(),
                    display_name: provider.map_or_else(
                        || identity.provider_id.clone(),
                        |provider| provider.brand_display_name().to_owned(),
                    ),
                    provider_id: identity.provider_id,
                    email: identity.email,
                    created_at: identity.created_at,
                }
            })
            .collect())
    }

    /// Removes one external identity from an Account, refusing the last way
    /// in when neither a password nor an email code remains.
    pub async fn unlink_identity(&self, account: Id, identity: Id) -> Result<(), HostingError> {
        // A way in counts only when this Deployment can actually offer it.
        let providers: Vec<&str> = self
            .external_providers()
            .iter()
            .map(|provider| provider.id.as_str())
            .collect();
        self.store
            .unlink_identity(
                account,
                identity,
                self.password_login(),
                self.email_otp_enabled(),
                &providers,
            )
            .await?;
        Ok(())
    }

    /// The providers the sign-in page offers, in display order.
    pub fn external_providers(&self) -> &[ExternalProvider] {
        &self.auth.providers
    }

    /// Starts one external sign-in and answers where the browser goes.
    ///
    /// A provider this deployment does not configure is an ordinary 404. A
    /// provider that cannot be reached answers a refusal the sign-in page can
    /// explain, because the caller is a browser navigation rather than a
    /// script that reads status codes.
    pub async fn external_start(
        &self,
        provider_id: &str,
        headers: &axum::http::HeaderMap,
        origin: &HostOrigin,
        request: ExternalStart,
    ) -> Result<ExternalStep, HostingError> {
        self.require_external_sign_in_supported()?;
        let provider = self
            .auth
            .provider(provider_id)
            .ok_or(HostingError::NotFound("no such sign-in provider"))?;
        let transport = self
            .external
            .as_ref()
            .ok_or(HostingError::ExternalSignInUnavailable)?;
        let return_to = request
            .return_to
            .as_deref()
            .filter(|value| is_safe_return_to(value))
            .map(str::to_owned);
        let page = if request.link_account.is_some() {
            // The User is signed in and adding a way in from the Account page.
            "/console/account"
        } else {
            refusal_page(request.invite.as_deref(), request.space_invite.as_deref())
        };
        let fragment =
            invitation_fragment(request.space_invite.as_deref(), request.invite.as_deref());
        let redirect_uri = provider.redirect_uri(&origin.origin);
        let (verifier, challenge) = pkce_pair();
        let state = random_token();
        let nonce = (provider.kind != ExternalProviderKind::GitHub).then(random_token);
        let binding = random_token();

        let endpoints = match self.oidc_endpoints(transport, provider).await {
            Ok(endpoints) => endpoints,
            Err(error) => {
                trace_provider_failure(provider, &error);
                return Ok(ExternalStep::refused(
                    origin.secure,
                    refusal_reason(&error),
                    page,
                    return_to.as_deref(),
                    fragment.as_deref(),
                ));
            }
        };
        let authorization_endpoint = endpoints.as_ref().map_or_else(
            || GitHubEndpoints::default().authorize,
            |oidc| oidc.authorization_endpoint.clone(),
        );
        let request_url = AuthorizeRequest {
            authorization_endpoint: &authorization_endpoint,
            client_id: &provider.client_id,
            redirect_uri: &redirect_uri,
            scopes: &provider.scopes,
            state: &state,
            nonce: nonce.as_deref(),
            code_challenge: &challenge,
        };
        let location = match provider.kind {
            ExternalProviderKind::GitHub => {
                github_authorize_url(
                    &request_url,
                    &GitHubEndpoints::default(),
                    transport.egress(),
                )
                .await
            }
            _ => authorize_url(&request_url, transport.egress()),
        };
        let location = match location {
            Ok(location) => location,
            Err(error) => {
                trace_provider_failure(provider, &error);
                return Ok(ExternalStep::refused(
                    origin.secure,
                    "failed",
                    page,
                    return_to.as_deref(),
                    fragment.as_deref(),
                ));
            }
        };

        let pending = PendingSignIn {
            provider_id: provider.id.clone(),
            binding: URL_SAFE_NO_PAD.encode(store::hash_token(&binding)),
            verifier,
            nonce,
            return_to,
            invite: request.invite,
            space_invite: request.space_invite,
            link_account_id: request.link_account.map(|account| account.to_string()),
            link_session_id: request.link_session.map(|session| session.to_string()),
        };
        let expires_at = auth_state_now() + i64::try_from(PENDING_TTL.as_micros()).unwrap_or(0);
        self.auth_state
            .put(
                PENDING_KIND,
                &state,
                serde_json::to_vec(&pending).map_err(|_| {
                    HostingError::Message("the sign-in could not be started".to_owned())
                })?,
                expires_at,
            )
            .await
            .map_err(|_| HostingError::Message("the sign-in could not be started".to_owned()))?;

        let _ = headers;
        Ok(ExternalStep {
            location,
            cookies: vec![binding_cookie(origin.secure, &binding)],
        })
    }

    /// Finishes one external sign-in the provider just answered.
    pub async fn external_callback(
        &self,
        provider_id: &str,
        headers: &axum::http::HeaderMap,
        origin: &HostOrigin,
        request: ExternalCallback,
    ) -> Result<ExternalStep, HostingError> {
        self.require_external_sign_in_supported()?;
        let Some(provider) = self.auth.provider(provider_id) else {
            return Ok(ExternalStep::refused(
                origin.secure,
                "failed",
                refusal_page(None, None),
                None,
                None,
            ));
        };
        let Some(transport) = self.external.as_ref() else {
            return Ok(ExternalStep::refused(
                origin.secure,
                "failed",
                refusal_page(None, None),
                None,
                None,
            ));
        };

        // The state is spent before anything else so a replayed callback
        // reaches no provider, and so two callbacks with one state earn one
        // sign-in.
        let Some(state) = request.state.as_deref() else {
            return Ok(ExternalStep::refused(
                origin.secure,
                "expired",
                refusal_page(None, None),
                None,
                None,
            ));
        };
        let Some(raw) = self
            .auth_state
            .consume(PENDING_KIND, state)
            .await
            .ok()
            .flatten()
        else {
            return Ok(ExternalStep::refused(
                origin.secure,
                "expired",
                refusal_page(None, None),
                None,
                None,
            ));
        };
        let Ok(pending) = serde_json::from_slice::<PendingSignIn>(&raw) else {
            return Ok(ExternalStep::refused(
                origin.secure,
                "expired",
                refusal_page(None, None),
                None,
                None,
            ));
        };
        let return_to = pending.return_to.clone();
        let page = if pending.link_account_id.is_some() {
            // The User is signed in and adding a way in from the Account page.
            "/console/account"
        } else {
            refusal_page(pending.invite.as_deref(), pending.space_invite.as_deref())
        };
        let fragment =
            invitation_fragment(pending.space_invite.as_deref(), pending.invite.as_deref());
        if pending.provider_id != provider.id {
            return Ok(ExternalStep::refused(
                origin.secure,
                "expired",
                page,
                return_to.as_deref(),
                // An unproven browser never gets the invitation back.
                None,
            ));
        }
        // The browser that started the trip must be the browser that finishes
        // it, so a leaked callback URL signs in no one.
        let presented = cookie_token(headers, binding_cookie_name(origin.secure))
            .map(store::hash_token)
            .unwrap_or([0_u8; 32]);
        if presented
            .ct_eq(&decode_binding(&pending.binding))
            .unwrap_u8()
            != 1
        {
            return Ok(ExternalStep::refused(
                origin.secure,
                "expired",
                page,
                return_to.as_deref(),
                // An unproven browser never gets the invitation back.
                None,
            ));
        }
        if let Some(error) = request.error.as_deref() {
            let reason = if error == "access_denied" {
                "cancelled"
            } else {
                "refused"
            };
            return Ok(ExternalStep::refused(
                origin.secure,
                reason,
                page,
                return_to.as_deref(),
                fragment.as_deref(),
            ));
        }
        let Some(code) = request.code.as_deref() else {
            return Ok(ExternalStep::refused(
                origin.secure,
                "failed",
                page,
                return_to.as_deref(),
                fragment.as_deref(),
            ));
        };

        let redirect_uri = provider.redirect_uri(&origin.origin);
        let identity = match self
            .read_identity(transport, provider, &redirect_uri, code, &pending)
            .await
        {
            Ok(identity) => identity,
            Err(reason) => {
                return Ok(ExternalStep::refused(
                    origin.secure,
                    reason,
                    page,
                    return_to.as_deref(),
                    fragment.as_deref(),
                ));
            }
        };
        if pending.link_account_id.is_some() {
            return match self
                .link_external_identity(provider, &identity, &pending, headers, origin)
                .await
            {
                Ok(step) => Ok(step),
                Err(reason) => Ok(ExternalStep::refused(
                    origin.secure,
                    reason,
                    page,
                    return_to.as_deref(),
                    fragment.as_deref(),
                )),
            };
        }
        match self
            .resolve_external_account(provider, identity, &pending, headers)
            .await
        {
            // The binding is spent either way, and a finished sign-in leaves
            // no reason for the cookie to stay in the browser.
            Ok(mut step) => {
                step.cookies.push(clear_binding_cookie(origin.secure));
                Ok(step)
            }
            Err(reason) => Ok(ExternalStep::refused(
                origin.secure,
                reason,
                page,
                return_to.as_deref(),
                fragment.as_deref(),
            )),
        }
    }

    /// Reads the provider's answer as the identity facts this deployment uses.
    async fn read_identity(
        &self,
        transport: &crate::oauth::ExternalSignIn,
        provider: &ExternalProvider,
        redirect_uri: &str,
        code: &str,
        pending: &PendingSignIn,
    ) -> Result<Identity, &'static str> {
        let endpoints = self
            .oidc_endpoints(transport, provider)
            .await
            .map_err(|error| {
                trace_provider_failure(provider, &error);
                refusal_reason(&error)
            })?;
        let egress = transport.egress();
        match provider.kind {
            ExternalProviderKind::GitHub => {
                let github = GitHubEndpoints::default();
                let access_token = github_exchange_code(
                    transport.client(),
                    &github,
                    &provider.client_id,
                    &provider.client_secret,
                    redirect_uri,
                    code,
                    &pending.verifier,
                    egress,
                )
                .await
                .map_err(|error| {
                    trace_provider_failure(provider, &error);
                    refusal_reason(&error)
                })?;
                // The numeric account identifier never changes, while the
                // login name does, so the identifier is the identity.
                let profile = github_user(transport.client(), &github, &access_token, egress)
                    .await
                    .map_err(|error| {
                        trace_provider_failure(provider, &error);
                        refusal_reason(&error)
                    })?;
                let provider_requires_email =
                    provider.requires_email(self.policy.security.require_email);
                let email = match github_primary_verified_email(
                    transport.client(),
                    &github,
                    &access_token,
                    egress,
                )
                .await
                {
                    Ok(email) => email,
                    Err(error) if !provider_requires_email => {
                        trace_provider_failure(provider, &error);
                        None
                    }
                    Err(error) => {
                        trace_provider_failure(provider, &error);
                        return Err(refusal_reason(&error));
                    }
                };
                Ok(Identity {
                    subject: profile.subject,
                    // GitHub answers only addresses it reports as verified,
                    // and a noreply address is a real identity.
                    email_verified: email.as_ref().map(|_| true),
                    email,
                    name: profile.name,
                    username: Some(profile.login),
                })
            }
            _ => {
                let endpoints = endpoints.ok_or("failed")?;
                let tokens = exchange_code(
                    transport.client(),
                    &endpoints,
                    &provider.client_id,
                    &provider.client_secret,
                    redirect_uri,
                    code,
                    &pending.verifier,
                    egress,
                )
                .await
                .map_err(|error| {
                    trace_provider_failure(provider, &error);
                    refusal_reason(&error)
                })?;
                let TokenSet {
                    id_token,
                    access_token,
                } = tokens;
                let Some(id_token) = id_token else {
                    return Err("refused");
                };
                let rules = IdTokenRules {
                    expected_issuer: &expected_issuer(provider),
                    audience: &provider.client_id,
                    nonce: pending.nonce.as_deref(),
                    microsoft_tenant: provider.microsoft_tenant_mode(),
                    require_email: provider.requires_email(self.policy.security.require_email),
                    now: neha::time::Timestamp::now().as_microseconds() / 1_000_000,
                };
                verify_id_token(
                    transport.client(),
                    transport.jwks(),
                    &endpoints,
                    &id_token,
                    &rules,
                    access_token.as_deref(),
                    egress,
                )
                .await
                .map_err(|error| {
                    trace_provider_failure(provider, &error);
                    refusal_reason(&error)
                })
            }
        }
    }

    /// Links one newly proved identity to the Account that started the link.
    async fn link_external_identity(
        &self,
        provider: &ExternalProvider,
        identity: &Identity,
        pending: &PendingSignIn,
        headers: &axum::http::HeaderMap,
        origin: &HostOrigin,
    ) -> Result<ExternalStep, &'static str> {
        let account_id = pending
            .link_account_id
            .as_deref()
            .ok_or("expired")?
            .to_owned();
        let session_id = pending
            .link_session_id
            .as_deref()
            .ok_or("expired")?
            .to_owned();
        let email = resolve_provider_email(provider, identity, self.policy.security.require_email)?;
        let email_verified = email.is_some() && identity.email_verified == Some(true);
        // The Host Session cookie is `SameSite=Strict`, so this cross-site
        // navigation cannot read it. The proved identity waits for one
        // same-origin request from the browser that started the link, and only
        // there are the Account and Session it named checked again.
        let waiter = protocol::random_token();
        let waiting = PendingLink {
            account_id,
            session_id,
            provider_id: provider.id.clone(),
            subject: identity.subject.clone(),
            email,
            email_verified,
        };
        let expires_at =
            auth_state_now() + i64::try_from(PENDING_LINK_TTL.as_micros()).unwrap_or(0);
        self.auth_state
            .put(
                PENDING_LINK_KIND,
                &waiter,
                serde_json::to_vec(&waiting).map_err(|_| "failed")?,
                expires_at,
            )
            .await
            .map_err(|_| "failed")?;
        let _ = headers;
        Ok(ExternalStep {
            location: format!("/console/account?oauth_pending={waiter}"),
            cookies: vec![clear_binding_cookie(origin.secure)],
        })
    }

    /// Finishes one link the provider just proved, for the signed-in browser.
    ///
    /// This runs same-origin, where the `SameSite=Strict` Session cookie is
    /// sent, so the Account and Session the ceremony started with are the ones
    /// that finish it.
    pub async fn complete_identity_link(
        &self,
        account: &HostAccount,
        session: &HostSession,
        token: &str,
    ) -> Result<CompletedIdentityLink, HostingError> {
        let Some(raw) = self
            .auth_state
            .consume(PENDING_LINK_KIND, token)
            .await
            .ok()
            .flatten()
        else {
            return Err(HostingError::ExternalRefused(
                "the link expired; start again",
            ));
        };
        let waiting: PendingLink = serde_json::from_slice(&raw)
            .map_err(|_| HostingError::ExternalRefused("the link expired; start again"))?;
        if waiting.account_id != account.id.to_string()
            || waiting.session_id != session.id.to_string()
        {
            return Err(HostingError::ExternalRefused(
                "the link expired; start again",
            ));
        }
        let linked = self
            .store
            .link_identity(
                account.id,
                &waiting.provider_id,
                &waiting.subject,
                waiting.email.as_deref(),
                waiting.email_verified,
            )
            .await
            .map_err(|error| match error {
                crate::store::HostError::IdentityTaken => HostingError::IdentityTaken,
                other => HostingError::Host(other),
            })?;
        let verified_email = if let Some(verified_account) = linked.verified_account {
            self.grant_initial_credit_if_eligible(&verified_account)
                .await;
            true
        } else {
            false
        };
        Ok(CompletedIdentityLink {
            provider_id: waiting.provider_id,
            verified_email,
        })
    }

    /// Resolves one proved identity to an Account and signs it in.
    async fn resolve_external_account(
        &self,
        provider: &ExternalProvider,
        identity: Identity,
        pending: &PendingSignIn,
        headers: &axum::http::HeaderMap,
    ) -> Result<ExternalStep, &'static str> {
        let email_verified_by_provider = identity.email_verified == Some(true);
        let email =
            resolve_provider_email(provider, &identity, self.policy.security.require_email)?;
        let client = neha::seam::SessionClient::new(BROWSER_CLIENT_KIND, "");
        let store = &self.store;
        let kind = client.kind.as_str();
        let name = client.name.as_str();

        // 1. The identity already signs in an Account.
        if let Some(account) = store
            .identity_account(&provider.id, &identity.subject)
            .await
            .map_err(|_| "failed")?
        {
            let token = store::random_token();
            let (account, _session) = store
                .sign_in_with_identity(
                    account.id,
                    &provider.id,
                    &identity.subject,
                    email.as_deref(),
                    kind,
                    name,
                    &store::hash_token(&token),
                )
                .await
                .map_err(|_| "failed")?;
            return Ok(self.signed_in_with_invitation(account, token, pending, headers));
        }

        // 2. A verified address that already belongs to an Account links to
        //    it, but only when the Account proved that same address too.
        let admission = self.admission_settings().await.map_err(|_| "failed")?;
        if let Some(ref email) = email
            && let Some((account, _hash)) =
                store.account_by_email(email).await.map_err(|_| "failed")?
        {
            if !account.email_verified || !email_verified_by_provider {
                return Err("verify_first");
            }
            if account.status != "active" {
                return Err("refused");
            }
            let token = store::random_token();
            let (account, _session) = store
                .sign_in_with_identity(
                    account.id,
                    &provider.id,
                    &identity.subject,
                    Some(email),
                    kind,
                    name,
                    &store::hash_token(&token),
                )
                .await
                .map_err(|error| match error {
                    crate::store::HostError::IdentityTaken => "taken",
                    _ => "failed",
                })?;
            return Ok(self.signed_in_with_invitation(account, token, pending, headers));
        }

        // 3. A new Account needs an admission: an invitation, an open
        //    deployment, or a provider that admits its own Users. The first
        //    Account of all comes from Operator setup, because claiming it
        //    later is refused, so an external sign-in never takes that place.
        if !self.store.has_accounts().await.map_err(|_| "failed")? {
            return Err("setup_required");
        }
        let token = store::random_token();
        let session_hash = store::hash_token(&token);
        let derived_username = if email.is_none() {
            Some(
                self.derive_unique_external_username(provider, &identity)
                    .await?,
            )
        } else {
            None
        };
        let display_name =
            new_account_display_name(&identity, email.as_deref(), derived_username.as_deref());
        if let Some(invite) = pending.invite.as_deref() {
            let account = store
                .redeem_account_invitation_with_identifier(
                    invite,
                    email.as_deref(),
                    derived_username.as_deref(),
                    &display_name,
                    // An external sign-in leaves the Account passwordless.
                    "",
                    &session_hash,
                    None,
                    false,
                    Some((&provider.id, &identity.subject)),
                )
                .await
                .map_err(|error| admission_refusal(&error))?;
            self.grant_initial_credit_if_eligible(&account).await;
            return Ok(self.signed_in(account, token, pending, headers));
        }
        if let Some(space_invite) = pending.space_invite.as_deref() {
            // A failed invitation read must abort before the Account and
            // Membership commit so a retry can still deliver the landing.
            let invitation = read_space_invitation_for_registration(store, space_invite).await?;
            let (account, session, space_id) = store
                .register_space_account_with_identity(
                    space_invite,
                    email.as_deref(),
                    derived_username.as_deref(),
                    &display_name,
                    "",
                    &session_hash,
                    None,
                    false,
                    Some((&provider.id, &identity.subject)),
                )
                .await
                .map_err(|error| admission_refusal(&error))?;
            self.grant_initial_credit_if_eligible(&account).await;
            // The Membership is committed, but entering the Space is a separate
            // handoff: a Space subdomain opens the Account there, and a name
            // collision sends the User back to the invitation page that can
            // change it.
            let joined = self
                .enter_joined_space(&account, &session, space_id, invitation.as_ref())
                .await;
            // A joined Space opens directly when the Desktop asked for the
            // approval page, but a provisioning refusal still needs the
            // invitation page that can change the display name.
            let target = match joined {
                Some(url) => pending.return_to.clone().unwrap_or(url),
                None => invitation_page(space_invite, pending.return_to.as_deref()),
            };
            return Ok(ExternalStep {
                location: target,
                cookies: vec![self.session_cookie(headers, &token)],
            });
        }
        // An invitation is admission enough; without one the deployment must
        // be open or the provider must admit its own Users.
        if !self.auth.allows_sign_up(
            provider,
            admission.registration_mode == crate::RegistrationMode::Open,
        ) {
            return Err("allows_no_sign_up");
        }
        let (account, session) = store
            .create_identity_account_with_identifier(
                &provider.id,
                &identity.subject,
                email.as_deref(),
                derived_username.as_deref(),
                email.is_some(),
                &display_name,
                admission.default_space_quota,
                kind,
                name,
                &session_hash,
            )
            .await
            .map_err(|error| admission_refusal(&error))?;
        self.grant_initial_credit_if_eligible(&account).await;
        let space_url = match self.space_control() {
            Ok(control) => control.complete_open_onboarding(&account, &session).await,
            Err(_) => None,
        };
        let target = match (pending.return_to.clone(), space_url) {
            (Some(return_to), _) => return_to,
            (None, Some(url)) => url,
            (None, None) => self.default_signed_in_location().to_owned(),
        };
        Ok(ExternalStep {
            location: target,
            cookies: vec![self.session_cookie(headers, &token)],
        })
    }

    /// Derives a clean, unique username for an email-less external Account.
    async fn derive_unique_external_username(
        &self,
        provider: &ExternalProvider,
        identity: &Identity,
    ) -> Result<String, &'static str> {
        let base = sanitize_external_username(
            identity
                .username
                .as_deref()
                .or(identity.name.as_deref())
                .unwrap_or(&provider.id),
            &provider.id,
        );
        if self
            .store
            .account_by_username(&base)
            .await
            .map_err(|_| "failed")?
            .is_none()
        {
            return Ok(base);
        }
        let stem: String = base.chars().take(54).collect();
        for _ in 0..8 {
            let suffix: String = protocol::random_token()
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .take(6)
                .collect::<String>()
                .to_ascii_lowercase();
            let candidate = format!("{stem}-{suffix}");
            if self
                .store
                .account_by_username(&candidate)
                .await
                .map_err(|_| "failed")?
                .is_none()
            {
                return Ok(candidate);
            }
        }
        Err("failed")
    }

    /// Signs one new Member into the Space it just joined.
    ///
    /// A committed Membership is not yet a Space Session: the Space opens the
    /// Account through the same handoff the password invitation path uses. A
    /// name collision or a Space still opening returns the invitation page,
    /// which already knows how to finish.
    async fn enter_joined_space(
        &self,
        account: &HostAccount,
        session: &HostSession,
        space_id: Id,
        invitation: Option<&HostSpaceInvitation>,
    ) -> Option<String> {
        let control = self.space_control().ok()?;
        if !self.proxy.deployment().is_cluster() {
            let space = self.store.space(space_id).await.ok().flatten()?;
            control.ensure_space_open(&space.address).await.ok()?;
        }
        let inviter_subject =
            invitation.map(|invitation| self.subject(invitation.space_id, invitation.created_by));
        match control
            .enter_space_from_invitation(
                account,
                session,
                space_id,
                None,
                invitation.map(|invitation| invitation.id),
                invitation.and_then(|invitation| invitation.landing_kind.as_deref()),
                invitation.and_then(|invitation| invitation.landing_id),
                inviter_subject.as_deref(),
            )
            .await
        {
            Ok(url) => {
                if let Some(invitation) = invitation {
                    self.record_invitation_accepted(space_id, account.id, invitation.id)
                        .await;
                }
                Some(url)
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.oauth.space_join_incomplete",
                    space = %space_id,
                    account = %account.id,
                    error = %error,
                    "The Account and Membership were saved; the invitation page can finish the entry"
                );
                None
            }
        }
    }

    /// Answers one signed-in Account, continuing the invitation it carried.
    ///
    /// The invitation page reads its token from the fragment, which never
    /// reaches the server, so the redirect restores it and the signed-in page
    /// accepts the invitation through the route that already does.
    fn signed_in_with_invitation(
        &self,
        account: HostAccount,
        token: String,
        pending: &PendingSignIn,
        headers: &axum::http::HeaderMap,
    ) -> ExternalStep {
        let mut step = self.signed_in(account, token, pending, headers);
        if let Some(space_invite) = pending.space_invite.as_deref() {
            // The invitation page accepts the invitation and can recover a
            // display-name collision. A Desktop-started sign-in keeps its
            // approval page in the query so the page returns there.
            step.location = invitation_page(space_invite, pending.return_to.as_deref());
        } else if let Some(invite) = pending.invite.as_deref() {
            step.location = format!("/invite#{}", urlencode(invite));
        }
        step
    }

    /// The default post-sign-in destination when no explicit `return_to` was requested.
    ///
    /// Single-origin deployments open the one Space at `/`; multi-Space
    /// deployments open `/console` directly so a reverse proxy can serve a
    /// custom homepage at `/` without catching signed-in Accounts.
    fn default_signed_in_location(&self) -> &'static str {
        if self.single_origin() {
            "/"
        } else {
            "/console"
        }
    }

    /// Answers one signed-in Account with its Session cookie.
    ///
    /// The Account itself is not read again: the Session cookie is the whole
    /// answer, and the next request resolves the Account from it.
    fn signed_in(
        &self,
        _account: HostAccount,
        token: String,
        pending: &PendingSignIn,
        headers: &axum::http::HeaderMap,
    ) -> ExternalStep {
        ExternalStep {
            location: pending
                .return_to
                .clone()
                .unwrap_or_else(|| self.default_signed_in_location().to_owned()),
            cookies: vec![self.session_cookie(headers, &token)],
        }
    }

    /// The endpoints one provider's protocol needs, when it speaks OIDC.
    async fn oidc_endpoints(
        &self,
        transport: &crate::oauth::ExternalSignIn,
        provider: &ExternalProvider,
    ) -> Result<Option<OidcEndpoints>, ProtocolError> {
        if provider.kind == ExternalProviderKind::GitHub {
            return Ok(None);
        }
        discover(
            transport.client(),
            &expected_issuer(provider),
            transport.egress(),
        )
        .await
        .map(Some)
    }
}

/// Signs an external identity in as a browser.
const BROWSER_CLIENT_KIND: &str = "browser";

/// The wire name of one provider kind.
fn provider_kind_name(kind: ExternalProviderKind) -> &'static str {
    match kind {
        ExternalProviderKind::Google => "google",
        ExternalProviderKind::GitHub => "github",
        ExternalProviderKind::Microsoft => "microsoft",
        ExternalProviderKind::Oidc => "oidc",
    }
}

/// The issuer one provider's discovery document must name.
fn expected_issuer(provider: &ExternalProvider) -> String {
    match provider.kind {
        ExternalProviderKind::Google => "https://accounts.google.com".to_owned(),
        ExternalProviderKind::Microsoft => format!(
            "https://login.microsoftonline.com/{}/v2.0",
            provider.tenant.as_deref().unwrap_or("common")
        ),
        ExternalProviderKind::Oidc => provider.issuer.clone().unwrap_or_default(),
        ExternalProviderKind::GitHub => String::new(),
    }
}

/// Whether one proved address belongs to a domain this provider admits.
fn admits_domain(provider: &ExternalProvider, email: &str) -> bool {
    if provider.allowed_email_domains.is_empty() {
        return true;
    }
    let Some((_, domain)) = email.rsplit_once('@') else {
        return false;
    };
    provider
        .allowed_email_domains
        .iter()
        .any(|allowed| allowed == domain)
}

/// Derives the display name a new Account shows.
///
/// The provider's own name wins, followed by its username/login, and finally
/// the address's local part or the derived username.
fn new_account_display_name(
    identity: &Identity,
    email: Option<&str>,
    username: Option<&str>,
) -> String {
    let candidate = identity
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            identity
                .username
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
        })
        .or_else(|| email.and_then(|address| address.split('@').next()))
        .or(username)
        .unwrap_or("user");
    let cleaned = candidate
        .chars()
        .filter(|character| !character.is_control())
        .take(neha::identity::MAX_DISPLAY_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_owned();
    if cleaned.is_empty() {
        username.unwrap_or("user").to_owned()
    } else {
        cleaned
    }
}

/// Normalizes a candidate username from an external provider's login or name.
fn sanitize_external_username(raw: &str, fallback_prefix: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control() && !ch.is_whitespace() && *ch != '@')
        .take(64)
        .collect();
    if !cleaned.is_empty() && store::normalize_username(&cleaned).is_ok() {
        return cleaned;
    }
    let prefix: String = fallback_prefix
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
        .take(20)
        .collect();
    let suffix: String = protocol::random_token()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    if prefix.is_empty() {
        format!("user-{suffix}")
    } else {
        format!("{prefix}-{suffix}")
    }
}

/// Maps a rejected admission to the reason the sign-in page explains.
fn admission_refusal(error: &crate::store::HostError) -> &'static str {
    match error {
        crate::store::HostError::IdentityTaken => "taken",
        crate::store::HostError::EmailTaken
        | crate::store::HostError::AccountExists
        | crate::store::HostError::UsernameTaken => "taken",
        crate::store::HostError::Invitation(_) | crate::store::HostError::InvitationNotPending => {
            "invitation"
        }
        _ => "failed",
    }
}

/// The reason code a protocol failure answers.
fn refusal_reason(error: &ProtocolError) -> &'static str {
    match error {
        ProtocolError::Unreachable => "unavailable",
        ProtocolError::Refused(_) => "refused",
    }
}

/// Records one provider failure without any code, token, or address.
fn trace_provider_failure(provider: &ExternalProvider, error: &ProtocolError) {
    let class = match error {
        ProtocolError::Unreachable => "unreachable",
        ProtocolError::Refused(_) => "refused",
    };
    tracing::warn!(
        target: "neha::hosting",
        event = "hosting.oauth.failed",
        provider = %provider.id,
        class,
        "an external sign-in failed"
    );
}

/// Returns whether a value is a same-origin path this deployment may send a
/// browser to after signing in.
fn is_safe_return_to(value: &str) -> bool {
    value.starts_with('/')
        && !value.starts_with("//")
        && !value.contains('\\')
        && !value.chars().any(char::is_control)
        && value.len() <= 2048
}

/// Percent-encodes one query value.
fn urlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// The name of the cookie that binds a callback to the browser that started it.
fn binding_cookie_name(secure: bool) -> &'static str {
    if secure {
        "__Host-neha_oauth"
    } else {
        "neha_oauth"
    }
}

/// The cookie a started authorization sets.
fn binding_cookie(secure: bool, value: &str) -> String {
    format!(
        "{}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{}",
        binding_cookie_name(secure),
        PENDING_TTL.as_secs(),
        if secure { "; Secure" } else { "" }
    )
}

/// The cookie a finished or refused authorization clears.
fn clear_binding_cookie(secure: bool) -> String {
    format!(
        "{}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}",
        binding_cookie_name(secure),
        if secure { "; Secure" } else { "" }
    )
}

/// Decodes one stored binding digest.
fn decode_binding(encoded: &str) -> [u8; 32] {
    let mut digest = [0_u8; 32];
    if let Ok(decoded) = URL_SAFE_NO_PAD.decode(encoded)
        && decoded.len() == digest.len()
    {
        digest.copy_from_slice(&decoded);
    }
    digest
}

/// Normalizes and validates an external provider's asserted email according to
/// the provider's domain allowlist, verification trust, and email requirement.
fn resolve_provider_email(
    provider: &ExternalProvider,
    identity: &Identity,
    deployment_requires_email: bool,
) -> Result<Option<String>, &'static str> {
    let provider_requires_email = provider.requires_email(deployment_requires_email);
    match identity
        .email
        .as_deref()
        .map(str::trim)
        .filter(|email| !email.is_empty())
    {
        Some(raw_email) => {
            let normalized = match store::normalize_email(raw_email) {
                Ok(email) => email,
                Err(_) if !provider_requires_email => return Ok(None),
                Err(_) => return Err("refused"),
            };
            if !admits_domain(provider, &normalized) {
                return Err("domain");
            }
            let proved = identity.email_verified == Some(true) || provider.trust_unverified_email;
            if proved {
                Ok(Some(normalized))
            } else if provider_requires_email {
                Err("unverified")
            } else {
                Ok(None)
            }
        }
        None => {
            if provider_requires_email {
                Err("refused")
            } else {
                Ok(None)
            }
        }
    }
}

/// The deployment's wall clock in Unix microseconds.
fn auth_state_now() -> i64 {
    neha_net::auth_state::unix_micros_now()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Connection as _;
    use sqlx::sqlite::SqliteConnectOptions;

    #[tokio::test]
    async fn a_registration_invitation_read_error_is_propagated_not_dropped() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path()).await.expect("a store");
        let database = directory.path().join("host").join(store::DATABASE_FILE);
        let options = SqliteConnectOptions::new().filename(&database);
        let mut connection = sqlx::SqliteConnection::connect_with(&options)
            .await
            .expect("a separate connection");
        sqlx::query("DROP TABLE space_invitations")
            .execute(&mut connection)
            .await
            .expect("drop the invitation table");
        drop(connection);
        assert!(
            matches!(
                read_space_invitation_for_registration(&store, "a-token").await,
                Err("failed")
            ),
            "an unreadable invitation must fail before registration commits"
        );
    }

    #[test]
    fn resolve_provider_email_degrades_blank_or_invalid_email_only_when_optional() {
        let mut provider = ExternalProvider {
            id: "oidc".to_owned(),
            kind: ExternalProviderKind::Oidc,
            display_name: "OIDC".to_owned(),
            client_id: "client".to_owned(),
            client_secret: "secret".to_owned(),
            issuer: Some("https://idp.example.test".to_owned()),
            tenant: None,
            scopes: vec!["openid".to_owned()],
            allowed_email_domains: Vec::new(),
            allow_sign_up: Some(true),
            trust_unverified_email: false,
            require_email: Some(false),
        };
        let identity_with = |email: Option<&str>| Identity {
            subject: "sub-1".to_owned(),
            email: email.map(str::to_owned),
            email_verified: Some(true),
            name: None,
            username: Some("octocat".to_owned()),
        };

        assert_eq!(
            resolve_provider_email(&provider, &identity_with(Some("")), true),
            Ok(None)
        );
        assert_eq!(
            resolve_provider_email(&provider, &identity_with(Some("   ")), true),
            Ok(None)
        );
        assert_eq!(
            resolve_provider_email(&provider, &identity_with(Some("not-an-email")), true),
            Ok(None)
        );

        provider.require_email = Some(true);
        assert_eq!(
            resolve_provider_email(&provider, &identity_with(Some("")), false),
            Err("refused")
        );
        assert_eq!(
            resolve_provider_email(&provider, &identity_with(Some("not-an-email")), false),
            Err("refused")
        );
    }
}
