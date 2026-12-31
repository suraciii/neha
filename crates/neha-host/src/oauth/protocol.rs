//! The OAuth 2.0 and OpenID Connect protocol engine behind external sign-in.
//!
//! The layer speaks the wire protocol only: it discovers an issuer's endpoints,
//! builds the browser's authorization URL, exchanges a code for tokens, verifies
//! an `id_token` against the provider's published signing keys, and reads the
//! few GitHub endpoints an OAuth 2.0 (non-OIDC) sign-in needs. It owns no
//! provider configuration, no account policy, no routing, and no session: the
//! hosting routes decide which provider is configured and what an accepted
//! identity may do.
//!
//! Every address is checked before it is called: HTTPS anywhere, or HTTP on a
//! loopback address, with no credentials or fragment. Under a deployment that
//! refuses private endpoints the host is also refused when it is a private or
//! loopback literal, and the HTTP client resolves through the shared egress
//! resolver so a public name cannot resolve to a private address either. No
//! request follows a redirect, no proxy is used, and every answer is read under
//! a size cap.
//!
//! A failure is a locally defined message. No authorization code, client secret,
//! token, `id_token`, or email address enters one, and the provider's own error
//! body is never echoed: only our classification and, at most, the HTTP status
//! code do.
//!
//! `id_token` verification accepts RS256, ES256, and ES384 only. `alg: none`,
//! every HS\* algorithm, and a key the matched JWK does not publish for that
//! algorithm are refused before any claim is trusted. Signing keys are cached
//! per `jwks_uri` for one hour in a bounded per-deployment [`JwksCache`]; an
//! unknown `kid` forces exactly one early refresh, which is what lets a
//! provider rotate keys without a restart.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::{
    AlgorithmParameters, EllipticCurve, Jwk, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse,
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use neha::config::{MicrosoftTenantMode, is_tenant_id};
use neha_net::net::{EgressResolver, SecurityPolicy, endpoint_is_allowed};
use rand::Rng as _;
use serde::Deserialize;
use serde::de::Deserializer;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// The User-Agent every outbound request carries.
const USER_AGENT: &str = concat!("neha/", env!("CARGO_PKG_VERSION"));

/// How long one request may wait for the provider.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The largest answer this module reads for one request.
const MAX_ANSWER_BYTES: usize = 64 * 1024;

/// The largest signing-key answer this module reads.
///
/// A key set outgrows the other answers because an Entra ID rotation publishes
/// a certificate chain beside each key.
const MAX_JWKS_BYTES: usize = 256 * 1024;

/// How far a provider's clock may differ from ours.
const CLOCK_SKEW_SECONDS: i64 = 60;

/// The random bytes one state, nonce, or PKCE verifier starts with.
const RANDOM_BYTES: usize = 32;

/// How long one provider's published signing keys stay valid without a refresh.
const JWKS_TTL: Duration = Duration::from_secs(60 * 60);

/// The GitHub OAuth 2.0 endpoints a sign-in calls.
const GITHUB_AUTHORIZE: &str = "https://github.com/login/oauth/authorize";
const GITHUB_TOKEN: &str = "https://github.com/login/oauth/access_token";
const GITHUB_USER: &str = "https://api.github.com/user";
const GITHUB_EMAILS: &str = "https://api.github.com/user/emails";

/// The one Microsoft issuer host a multi-tenant sign-in accepts.
const MICROSOFT_ISSUER_HOST: &str = "login.microsoftonline.com";

/// The `/v2.0` segment every Microsoft issuer names.
const MICROSOFT_ISSUER_VERSION: &str = "v2.0";

/// The tenant Microsoft gives a personal Microsoft account.
///
/// Microsoft verifies the address of a personal account when the account is
/// created, so a token from this tenant proves its `email` claim without the
/// `email_verified` claim Entra ID does not publish.
pub const MICROSOFT_CONSUMER_TENANT_ID: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";

/// Builds the one HTTP client every external sign-in request uses.
///
/// A User-Agent is required by GitHub and by several identity providers behind
/// edge proxies. Redirects stay unfollowed so an endpoint cannot hand a code,
/// a secret, or a token to another address. The environment's proxy variables
/// are disabled before the deployment's own proxy is added, so only the
/// deployment's outbound boundary routes a request: an operator's `NO_PROXY`
/// or `HTTPS_PROXY` must not reach around `NEHA_OUTBOUND_PROXY`.
///
/// `None` means the deployment configured an outbound proxy this build cannot
/// parse: external sign-in then answers its refusal instead of quietly reaching
/// the provider directly.
pub fn build_client(policy: &SecurityPolicy) -> Option<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        // Clears `HTTP_PROXY`, `HTTPS_PROXY`, and `NO_PROXY`; the deployment's
        // proxy below is added to the cleared list.
        .no_proxy();
    match policy.outbound_proxy.as_deref() {
        // A configured proxy is the operator's outbound boundary: it filters
        // the destination, so this client keeps no resolver of its own.
        Some(proxy) => {
            builder = builder.proxy(reqwest::Proxy::all(proxy).ok()?);
        }
        None => {
            if !policy.allow_private_endpoints {
                // A public name must not resolve to a private or loopback
                // address, and the operator's own exceptions stay admitted.
                builder =
                    builder.dns_resolver(std::sync::Arc::new(EgressResolver::with_allowlist(
                        false,
                        std::sync::Arc::clone(&policy.outbound_allowlist),
                    )));
            }
        }
    }
    builder.build().ok()
}

/// Why one external sign-in request failed.
///
/// Every message is locally defined. A refusal names our classification and a
/// status code only; the provider's answer body never enters one.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    /// The endpoint was unreachable, the request timed out, TLS failed, or the
    /// provider answered a server error.
    #[error("the identity provider could not be reached")]
    Unreachable,
    /// The provider answered something this layer does not accept.
    #[error("{0}")]
    Refused(String),
}

/// The refusal this layer raises for an unacceptable answer.
fn refused(message: impl Into<String>) -> ProtocolError {
    ProtocolError::Refused(message.into())
}

/// The OIDC discovery endpoints this layer uses.
#[derive(Clone, Debug)]
pub struct OidcEndpoints {
    /// The issuer identifier the discovery document published.
    pub issuer: String,
    /// Where the browser starts the authorization request.
    pub authorization_endpoint: String,
    /// Where a code is exchanged for tokens.
    pub token_endpoint: String,
    /// Where the issuer publishes its signing keys.
    pub jwks_uri: String,
    /// Where user claims the `id_token` left out are read, when published.
    pub userinfo_endpoint: Option<String>,
}

/// Reads and checks `<issuer>/.well-known/openid-configuration`.
///
/// The published issuer must name the issuer that was asked for, with one
/// trailing slash tolerated. Every published endpoint must be an acceptable
/// address under [`neha_net::net::SecurityPolicy`].
pub async fn discover(
    client: &reqwest::Client,
    issuer: &str,
    egress: &SecurityPolicy,
) -> Result<OidcEndpoints, ProtocolError> {
    let issuer_url = parse_identifier(issuer, "the issuer", egress)?;
    let url = openid_configuration_url(&issuer_url);
    let value = get_json(client, url, egress, "the discovery document").await?;
    let document = value
        .as_object()
        .ok_or_else(|| refused("the discovery document is not a JSON object"))?;
    let published = document
        .get("issuer")
        .and_then(Value::as_str)
        .ok_or_else(|| refused("the discovery document names no issuer"))?;
    if !discovery_issuer_matches(published, issuer) {
        return Err(refused("the discovery document names another issuer"));
    }

    Ok(OidcEndpoints {
        issuer: published.to_owned(),
        authorization_endpoint: published_endpoint(
            document,
            "authorization_endpoint",
            "the authorization endpoint",
            egress,
        )?,
        token_endpoint: published_endpoint(
            document,
            "token_endpoint",
            "the token endpoint",
            egress,
        )?,
        jwks_uri: published_endpoint(document, "jwks_uri", "the signing key endpoint", egress)?,
        userinfo_endpoint: match document.get("userinfo_endpoint") {
            None => None,
            Some(Value::String(text)) => {
                require_endpoint(
                    &parse_url(text, "the user information endpoint")?,
                    "the user information endpoint",
                    egress,
                )?;
                Some(text.clone())
            }
            Some(_) => return Err(refused("the user information endpoint is not an address")),
        },
    })
}

/// The OpenID Connect configuration address of one issuer: the well-known
/// suffix follows the issuer's own path.
///
/// The path is set rather than resolved. `Url::join` reads a path that begins
/// with `//` as another authority, which would let a configured issuer send the
/// discovery request, and the code it carries, to a host of its choosing.
fn openid_configuration_url(issuer: &reqwest::Url) -> reqwest::Url {
    let mut base = issuer.clone();
    base.set_query(None);
    base.set_fragment(None);
    let path = base.path().trim_end_matches('/');
    base.set_path(&format!("{path}/.well-known/openid-configuration"));

    base
}

/// One required endpoint of a discovery document, already accepted by the
/// outbound policy.
fn published_endpoint(
    document: &serde_json::Map<String, Value>,
    field: &str,
    what: &str,
    egress: &SecurityPolicy,
) -> Result<String, ProtocolError> {
    let text = document
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| refused(format!("the discovery document names no {field}")))?;
    require_endpoint(&parse_url(text, what)?, what, egress)?;
    Ok(text.to_owned())
}

/// One authorization request, before it is sent to the browser.
pub struct AuthorizeRequest<'a> {
    /// The authorization endpoint the browser opens.
    pub authorization_endpoint: &'a str,
    /// The client identifier this deployment registered.
    pub client_id: &'a str,
    /// The callback the provider may answer at.
    pub redirect_uri: &'a str,
    /// The scopes the sign-in asks for.
    pub scopes: &'a [String],
    /// The one-time state the callback must carry back.
    pub state: &'a str,
    /// The one-time nonce the `id_token` must carry back (OIDC only).
    pub nonce: Option<&'a str>,
    /// The S256 challenge of this sign-in's PKCE verifier.
    pub code_challenge: &'a str,
}

/// Builds the URL the browser opens for an OIDC authorization request.
pub fn authorize_url(
    request: &AuthorizeRequest<'_>,
    egress: &SecurityPolicy,
) -> Result<String, ProtocolError> {
    authorization_url(request, true, egress)
}

/// Builds one authorization URL, with or without the OIDC nonce.
fn authorization_url(
    request: &AuthorizeRequest<'_>,
    with_nonce: bool,
    egress: &SecurityPolicy,
) -> Result<String, ProtocolError> {
    let mut url = parse_url(request.authorization_endpoint, "the authorization endpoint")?;
    require_transport(&url, "the authorization endpoint", egress)?;
    {
        let mut parameters = url.query_pairs_mut();
        parameters.append_pair("response_type", "code");
        parameters.append_pair("client_id", request.client_id);
        parameters.append_pair("redirect_uri", request.redirect_uri);
        if !request.scopes.is_empty() {
            parameters.append_pair("scope", &request.scopes.join(" "));
        }
        parameters.append_pair("state", request.state);
        parameters.append_pair("code_challenge", request.code_challenge);
        parameters.append_pair("code_challenge_method", "S256");
        if let (true, Some(nonce)) = (with_nonce, request.nonce) {
            parameters.append_pair("nonce", nonce);
        }
    }

    Ok(url.to_string())
}

/// A fresh PKCE verifier and its S256 challenge.
pub fn pkce_pair() -> (String, String) {
    let verifier = random_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// A 32-byte random value as base64url without padding.
pub fn random_token() -> String {
    let mut bytes = [0_u8; RANDOM_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The tokens one code exchange returned.
#[derive(Clone, Default)]
pub struct TokenSet {
    /// The signed identity token, when the provider issued one.
    pub id_token: Option<String>,
    /// The bearer token the UserInfo endpoint accepts.
    pub access_token: Option<String>,
}

/// Prints which tokens the exchange returned, never the tokens.
///
/// An access token is a bearer credential and an identity token carries the
/// person's claims, so neither may reach a log line. Which of the two the
/// provider issued is what explains a refused sign-in.
impl std::fmt::Debug for TokenSet {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TokenSet")
            .field("id_token", &self.id_token.as_ref().map(|_| "<redacted>"))
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// Exchanges one authorization code for tokens with `client_secret_post`.
#[allow(clippy::too_many_arguments)] // The wire request has this shape.
pub async fn exchange_code(
    client: &reqwest::Client,
    endpoints: &OidcEndpoints,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
    egress: &SecurityPolicy,
) -> Result<TokenSet, ProtocolError> {
    let url = parse_url(&endpoints.token_endpoint, "the token endpoint")?;
    require_endpoint(&url, "the token endpoint", egress)?;
    let response = client
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", redirect_uri),
            ("code", code),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .map_err(|_| ProtocolError::Unreachable)?;
    let value = answer_json(response, "the token endpoint", MAX_ANSWER_BYTES).await?;
    let tokens = value
        .as_object()
        .ok_or_else(|| refused("the token endpoint's answer is not a JSON object"))?;
    let id_token = optional_string(tokens, "id_token")?;
    let access_token = optional_string(tokens, "access_token")?;
    if id_token.is_none() && access_token.is_none() {
        return Err(refused("the token endpoint returned no token"));
    }

    Ok(TokenSet {
        id_token,
        access_token,
    })
}

/// The identity facts one external sign-in establishes.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    /// The provider's stable subject identifier.
    pub subject: String,
    /// The account email the provider asserts, when it asserts one.
    pub email: Option<String>,
    /// `None` means the provider declared no usable `email_verified` claim.
    pub email_verified: Option<bool>,
    /// The display name the provider asserts, when it asserts one.
    pub name: Option<String>,
    /// The provider's login or `preferred_username`, when it asserts one.
    pub username: Option<String>,
}

/// Prints whether the provider proved an address, never the person.
///
/// A subject, an address, and a name identify the Account, so they stay out of
/// a log line; the verification outcome is the one fact a refused sign-in turns
/// on, and it names nobody.
impl std::fmt::Debug for Identity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Identity")
            .field("subject", &"<redacted>")
            .field("email", &self.email.as_ref().map(|_| "<redacted>"))
            .field("email_verified", &self.email_verified)
            .field("name", &self.name.as_ref().map(|_| "<redacted>"))
            .field("username", &self.username.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Everything one `id_token` verification checks.
pub struct IdTokenRules<'a> {
    /// The issuer expected in `iss`, or the Microsoft sentinel it stands in for.
    pub expected_issuer: &'a str,
    /// The client identifier `aud` must name.
    pub audience: &'a str,
    /// The one-time nonce the token must repeat, when the sign-in sent one.
    pub nonce: Option<&'a str>,
    /// The Microsoft tenant form this provider signs in against, or `None` for
    /// any other provider.
    ///
    /// Present exactly when the provider's kind is Microsoft. A Microsoft
    /// token is held to `iss`/`tid` rules and to the provider's own way of
    /// proving an address; every other provider keeps the standard rules.
    pub microsoft_tenant: Option<MicrosoftTenantMode>,
    /// Whether this provider requires an email address from the identity.
    ///
    /// When `false`, a non-subject-mismatch UserInfo failure degrades cleanly
    /// and keeps the verified `id_token` identity.
    pub require_email: bool,
    /// The current UNIX time in seconds.
    pub now: i64,
}

/// Verifies one `id_token` and returns the identity facts it establishes.
///
/// The signature is verified against the provider's published keys; only
/// RS256, ES256, and ES384 are accepted. Then `iss`, `aud`, `exp`, `nbf`, and
/// `nonce` are checked. When the token carries no email and the provider
/// publishes a UserInfo endpoint, one UserInfo request completes the identity.
pub async fn verify_id_token(
    client: &reqwest::Client,
    jwks: &JwksCache,
    endpoints: &OidcEndpoints,
    token: &str,
    rules: &IdTokenRules<'_>,
    access_token: Option<&str>,
    egress: &SecurityPolicy,
) -> Result<Identity, ProtocolError> {
    let header =
        decode_header(token).map_err(|_| refused("the identity token is not a valid JWT"))?;
    if !matches!(
        header.alg,
        Algorithm::RS256 | Algorithm::ES256 | Algorithm::ES384
    ) {
        return Err(refused(
            "the identity token uses a signature algorithm external sign-in does not accept",
        ));
    }
    let kid = header
        .kid
        .as_deref()
        .ok_or_else(|| refused("the identity token names no signing key"))?;
    let jwks_url = parse_url(&endpoints.jwks_uri, "the signing key endpoint")?;
    require_endpoint(&jwks_url, "the signing key endpoint", egress)?;

    let mut keys = cached_keys(client, jwks, &jwks_url, egress).await?;
    let key = match decoding_key_for(&keys, kid, header.alg) {
        KeyLookup::Found(key) => key,
        KeyLookup::Unusable(error) => return Err(error),
        KeyLookup::Unknown => {
            // A provider rotates keys without notice; one early refresh is the
            // only retry this layer spends on an unknown key id.
            keys = fetch_keys(client, jwks, &jwks_url, egress).await?;
            match decoding_key_for(&keys, kid, header.alg) {
                KeyLookup::Found(key) => key,
                KeyLookup::Unusable(error) => return Err(error),
                KeyLookup::Unknown => {
                    return Err(refused(
                        "the identity token is signed by a key the provider does not publish",
                    ));
                }
            }
        }
    };

    let mut validation = Validation::new(header.alg);
    // Time is checked below against the caller's clock, so a skewed host clock
    // or a fixed test clock does not change the outcome.
    validation.validate_exp = false;
    validation.validate_nbf = false;
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    validation.set_audience(&[rules.audience]);
    let claims = decode::<IdClaims>(token, &key, &validation)
        .map_err(|error| classify_token_error(&error))?
        .claims;

    if !issuer_allowed(&claims.iss, rules) {
        return Err(refused("the identity token names another issuer"));
    }
    if let Some(mode) = rules.microsoft_tenant
        && !microsoft_tenant_allowed(claims.tid.as_deref(), &claims.iss, mode)
    {
        return Err(refused(
            "the identity token names a tenant or issuer it does not belong to",
        ));
    }
    if rules
        .nonce
        .is_some_and(|expected| claims.nonce.as_deref() != Some(expected))
    {
        return Err(refused(
            "the identity token does not repeat the nonce the sign-in started with",
        ));
    }
    if rules.now > claims.exp.saturating_add(CLOCK_SKEW_SECONDS) {
        return Err(refused("the identity token has expired"));
    }
    if let Some(nbf) = claims.nbf
        && nbf > rules.now.saturating_add(CLOCK_SKEW_SECONDS)
    {
        return Err(refused("the identity token is not valid yet"));
    }
    // With several audiences the spec requires the authorized party to name
    // this client; without it, a token minted for another client that also
    // lists this one as an audience would pass the audience check alone.
    if let Audience::Many(audiences) = &claims.aud
        && audiences.len() > 1
        && claims.azp.is_none()
    {
        return Err(refused(
            "the identity token is issued for more than one client",
        ));
    }
    // An authorized party that is present must name this client however many
    // audiences the token carries (OpenID Connect Core §3.1.3.7 rule 5): a
    // token another client's authorization produced must not sign in here.
    if claims
        .azp
        .as_deref()
        .is_some_and(|authorized| authorized != rules.audience)
    {
        return Err(refused(
            "the identity token names another client as its authorized party",
        ));
    }
    if claims.sub.is_empty() {
        return Err(refused("the identity token names no subject"));
    }

    let mut identity = Identity {
        subject: claims.sub,
        email: claims.email.filter(|email| !email.trim().is_empty()),
        email_verified: claims.email_verified,
        name: claims.name,
        username: claims.preferred_username,
    };
    complete_from_userinfo(
        client,
        endpoints,
        &mut identity,
        access_token,
        rules.require_email,
        egress,
    )
    .await?;
    // The provider's own way of proving an address is applied once, after every
    // source of the address and its verification has contributed.
    identity.email_verified = email_verified(
        rules.microsoft_tenant,
        claims.tid.as_deref(),
        claims.xms_edov,
        identity.email.as_deref(),
        identity.email_verified,
    );

    Ok(identity)
}

/// The claims of one `id_token` this layer trusts after verification.
#[derive(Deserialize)]
struct IdClaims {
    /// The provider's stable subject identifier.
    sub: String,
    /// The issuer that signed the token.
    iss: String,
    /// The Microsoft tenant the token was issued for.
    #[serde(default)]
    tid: Option<String>,
    /// The client or clients the token was issued to.
    aud: Audience,
    /// When the token stops being valid.
    exp: i64,
    /// When the token starts being valid, when the provider states it.
    #[serde(default)]
    nbf: Option<i64>,
    /// The one-time value the sign-in started with.
    #[serde(default)]
    nonce: Option<String>,
    /// The authorized party, when the token names one.
    #[serde(default)]
    azp: Option<String>,
    /// The asserted account email.
    #[serde(default)]
    email: Option<String>,
    /// Whether the provider verified the asserted email.
    #[serde(default, deserialize_with = "optional_flexible_bool")]
    email_verified: Option<bool>,
    /// Whether Microsoft proved the asserted address's domain belongs to the
    /// organization (Email Domain Owner Verified).
    #[serde(default, deserialize_with = "optional_flexible_bool")]
    xms_edov: Option<bool>,
    /// The asserted display name.
    #[serde(default)]
    name: Option<String>,
    /// The asserted preferred username, when published.
    #[serde(default)]
    preferred_username: Option<String>,
}

/// Prints the token's protocol facts, never the person's claims.
///
/// An issuer, an audience, a tenant, and an authorized party are published
/// identifiers that explain which rules a token is held to; a subject, a
/// one-time nonce, an address, and a name identify or reach the person, so none
/// of them enters a log line.
impl std::fmt::Debug for IdClaims {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IdClaims")
            .field("sub", &"<redacted>")
            .field("iss", &self.iss)
            .field("tid", &self.tid)
            .field("aud", &self.aud)
            .field("exp", &self.exp)
            .field("nbf", &self.nbf)
            .field("nonce", &self.nonce.as_ref().map(|_| "<redacted>"))
            .field("azp", &self.azp)
            .field("email", &self.email.as_ref().map(|_| "<redacted>"))
            .field("email_verified", &self.email_verified)
            .field("xms_edov", &self.xms_edov)
            .field("name", &self.name.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// The claims one UserInfo answer carries.
#[derive(Deserialize)]
struct UserInfoClaims {
    /// The subject the answer speaks for; it must match the token's.
    #[serde(default)]
    sub: Option<String>,
    /// The asserted account email.
    #[serde(default)]
    email: Option<String>,
    /// Whether the provider verified the asserted email.
    #[serde(default, deserialize_with = "optional_flexible_bool")]
    email_verified: Option<bool>,
    /// The asserted display name.
    #[serde(default)]
    name: Option<String>,
    /// The asserted preferred username, when published.
    #[serde(default)]
    preferred_username: Option<String>,
}

/// Prints the protocol facts of one UserInfo answer, never the person's.
///
/// The address and the name may not reach a log line, and the subject names the
/// person; whether the provider verified the address is the fact that matters.
impl std::fmt::Debug for UserInfoClaims {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UserInfoClaims")
            .field("sub", &"<redacted>")
            .field("email", &self.email.as_ref().map(|_| "<redacted>"))
            .field("email_verified", &self.email_verified)
            .field("name", &self.name.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// The `aud` claim: one client, or several.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Audience {
    /// A token issued to one client. `jsonwebtoken` validates the value; the
    /// `String` field ensures serde still requires a string `aud` claim.
    One(#[allow(dead_code)] String),
    /// A token issued to several clients.
    Many(Vec<String>),
}

/// Why a UserInfo lookup did not return usable claims.
enum UserInfoError {
    /// UserInfo returned a different `sub` than the verified `id_token`.
    /// This must always be refused, even when an email is not required.
    SubjectMismatch(ProtocolError),
    /// Any transport, status, decoding, or missing-subject failure.
    Other(ProtocolError),
}

impl From<ProtocolError> for UserInfoError {
    fn from(error: ProtocolError) -> Self {
        Self::Other(error)
    }
}

/// Reads the UserInfo claims one access token is allowed to see.
async fn userinfo_claims(
    client: &reqwest::Client,
    endpoint: &str,
    access_token: &str,
    subject: &str,
    egress: &SecurityPolicy,
) -> Result<UserInfoClaims, UserInfoError> {
    let url = parse_url(endpoint, "the user information endpoint")?;
    require_endpoint(&url, "the user information endpoint", egress)?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|_| ProtocolError::Unreachable)?;
    let value = answer_json(response, "the user information endpoint", MAX_ANSWER_BYTES).await?;
    let claims = serde_json::from_value::<UserInfoClaims>(value)
        .map_err(|_| refused("the user information answer is not valid"))?;
    match claims.sub.as_deref() {
        Some(named) if named == subject => Ok(claims),
        Some(_) => Err(UserInfoError::SubjectMismatch(refused(
            "the user information answer names another subject",
        ))),
        None => Err(UserInfoError::Other(refused(
            "the user information answer names no subject",
        ))),
    }
}

/// Completes one identity from the provider's UserInfo endpoint.
///
/// A token that names no address is completed from UserInfo, as it always was;
/// when the provider does not require an email, a non-subject-mismatch
/// UserInfo failure degrades cleanly and keeps the verified `id_token`
/// identity. A token that names an address but carries no `email_verified`
/// gets one UserInfo request to look for that claim, and the answer only
/// counts for the same address: UserInfo speaking for another mailbox must not
/// verify this one. That second request is best-effort except for a subject
/// mismatch, which is always refused.
async fn complete_from_userinfo(
    client: &reqwest::Client,
    endpoints: &OidcEndpoints,
    identity: &mut Identity,
    access_token: Option<&str>,
    require_email: bool,
    egress: &SecurityPolicy,
) -> Result<(), ProtocolError> {
    let (Some(userinfo), Some(access_token)) =
        (endpoints.userinfo_endpoint.as_deref(), access_token)
    else {
        return Ok(());
    };
    if identity.email.is_none() {
        let claims = match userinfo_claims(
            client,
            userinfo,
            access_token,
            &identity.subject,
            egress,
        )
        .await
        {
            Ok(claims) => claims,
            Err(UserInfoError::SubjectMismatch(error)) => return Err(error),
            Err(UserInfoError::Other(error)) => {
                if require_email {
                    return Err(error);
                }
                return Ok(());
            }
        };
        identity.email_verified = claims.email_verified;
        if identity.name.is_none() {
            identity.name = claims.name;
        }
        if identity.username.is_none() {
            identity.username = claims.preferred_username;
        }
        identity.email = claims.email.filter(|email| !email.trim().is_empty());

        return Ok(());
    }
    if identity.email_verified.is_some() {
        return Ok(());
    }
    let claims =
        match userinfo_claims(client, userinfo, access_token, &identity.subject, egress).await {
            Ok(claims) => claims,
            Err(UserInfoError::SubjectMismatch(error)) => return Err(error),
            Err(UserInfoError::Other(_)) => return Ok(()),
        };
    let speaks_for_the_token = match (identity.email.as_deref(), claims.email.as_deref()) {
        (Some(asserted), Some(found)) => same_address(asserted, found),
        _ => false,
    };
    if speaks_for_the_token {
        identity.email_verified = claims.email_verified;
    }

    Ok(())
}

/// Whether two asserted addresses name the same mailbox.
///
/// The Account layer normalizes an address before it stores it, so the same
/// normalization decides here whether UserInfo speaks for the token's address.
fn same_address(one: &str, other: &str) -> bool {
    match (
        crate::store::normalize_email(one),
        crate::store::normalize_email(other),
    ) {
        (Ok(one), Ok(other)) => one == other,
        _ => false,
    }
}

/// Whether one provider's token proves the asserted email address.
///
/// `claimed` is the `email_verified` claim the token or UserInfo carried, which
/// is the whole answer for every provider but Microsoft. Entra ID usually
/// publishes no such claim, so a Microsoft provider proves the address another
/// way: Microsoft verifies a personal account's address when it creates the
/// account, and an organization that enabled the optional `xms_edov` claim has
/// proved it owns the address's domain. A multi-tenant organization account
/// that proves neither leaves its address unverified, because any tenant could
/// otherwise assert any address.
fn email_verified(
    microsoft_tenant: Option<MicrosoftTenantMode>,
    tid: Option<&str>,
    domain_owner: Option<bool>,
    email: Option<&str>,
    claimed: Option<bool>,
) -> Option<bool> {
    if microsoft_tenant.is_none() {
        return claimed;
    }
    let named = email.is_some_and(|email| !email.trim().is_empty());
    if claimed == Some(true) && named {
        return Some(true);
    }
    let personal = tid.is_some_and(|tid| {
        tid.trim()
            .eq_ignore_ascii_case(MICROSOFT_CONSUMER_TENANT_ID)
    });
    let domain_owner = domain_owner == Some(true);

    Some(named && (personal || domain_owner))
}

/// Whether one `iss` claim names the issuer this sign-in expects.
fn issuer_allowed(issuer: &str, rules: &IdTokenRules<'_>) -> bool {
    match rules.microsoft_tenant {
        // Every other provider names exactly one issuer, compared as a string.
        None => same_issuer(issuer, rules.expected_issuer),
        Some(mode) => microsoft_issuer_allowed(issuer, rules.expected_issuer, mode),
    }
}

/// Whether one Microsoft `iss` names a tenant the configured mode admits.
///
/// Microsoft signs every token with the issuing tenant's GUID, never with the
/// sentinel the deployment configured, so a literal `/common/v2.0` is another
/// issuer and a `{tenantid}` template is no tenant at all.
fn microsoft_issuer_allowed(issuer: &str, expected: &str, mode: MicrosoftTenantMode) -> bool {
    let Some(tenant) = microsoft_issuer_tenant(issuer) else {
        return false;
    };
    match mode {
        MicrosoftTenantMode::Single => {
            microsoft_issuer_tenant(expected).is_some_and(|expected| expected == tenant)
        }
        MicrosoftTenantMode::Common => true,
        MicrosoftTenantMode::Organizations => tenant != MICROSOFT_CONSUMER_TENANT_ID,
        MicrosoftTenantMode::Consumers => tenant == MICROSOFT_CONSUMER_TENANT_ID,
    }
}

/// Whether one Microsoft token's `tid` names the tenant its `iss` names, and
/// whether the configured mode admits that tenant.
///
/// A sentinel stands for whichever tenant issued the token, so the signed
/// `tid` is what binds the two together; a token without one, or one whose
/// `tid` names another tenant, is refused.
fn microsoft_tenant_allowed(tid: Option<&str>, issuer: &str, mode: MicrosoftTenantMode) -> bool {
    let (Some(tenant), Some(tid)) = (microsoft_issuer_tenant(issuer), tid) else {
        return false;
    };
    let tid = tid.trim().to_ascii_lowercase();
    if tid != tenant {
        return false;
    }
    match mode {
        MicrosoftTenantMode::Single | MicrosoftTenantMode::Common => true,
        MicrosoftTenantMode::Organizations => tid != MICROSOFT_CONSUMER_TENANT_ID,
        MicrosoftTenantMode::Consumers => tid == MICROSOFT_CONSUMER_TENANT_ID,
    }
}

/// The lowercase tenant GUID one Microsoft issuer names.
///
/// The issuer is exactly `https://login.microsoftonline.com/<tenant-id>/v2.0`.
/// A sentinel, the `{tenantid}` template a discovery document publishes, and
/// any other host, port, credentials, query, fragment, or path segment name no
/// tenant and are refused, so a token's issuer can never be another provider or
/// a template standing in for one.
fn microsoft_issuer_tenant(issuer: &str) -> Option<String> {
    let url = reqwest::Url::parse(issuer).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut segments = url.path_segments()?;
    let (tenant, version) = (segments.next()?, segments.next()?);
    if segments.next().is_some() || version != MICROSOFT_ISSUER_VERSION {
        return None;
    }
    let tenant = tenant.to_ascii_lowercase();
    is_tenant_id(&tenant).then_some(tenant)
}

/// What one published key set says about the `kid` a token names.
enum KeyLookup {
    /// A published key can verify this token.
    Found(DecodingKey),
    /// Keys name this `kid`, but none of them may verify this token.
    Unusable(ProtocolError),
    /// No published key names this `kid` at all.
    Unknown,
}

/// The first decoding key the published set holds for one `kid` and algorithm.
///
/// RFC 7517 §4.5 lets several keys share a `kid` when they differ in `use` or
/// `alg`, and a provider may publish an encryption key in front of the signing
/// key. Every entry with this `kid` is tried, and the first one that may verify
/// this token wins; an entry published for encryption, for another algorithm,
/// or with the wrong shape is skipped rather than refused.
fn decoding_key_for(keys: &[Jwk], kid: &str, algorithm: Algorithm) -> KeyLookup {
    let mut named = keys
        .iter()
        .filter(|jwk| jwk.common.key_id.as_deref() == Some(kid));
    let Some(first) = named.next() else {
        return KeyLookup::Unknown;
    };
    let mut refusal = None;
    for jwk in std::iter::once(first).chain(named) {
        match decoding_key(jwk, algorithm) {
            Ok(key) => return KeyLookup::Found(key),
            Err(error) => refusal = refusal.or(Some(error)),
        }
    }

    // Every matching key was unusable, so the first refusal found describes
    // the whole set; the set is not refreshed for a key that is published.
    match refusal {
        Some(error) => KeyLookup::Unusable(error),
        None => KeyLookup::Unknown,
    }
}

/// The decoding key of one JWK, refused unless the key is published for
/// signatures, declares the token's algorithm, and has that algorithm's shape.
fn decoding_key(jwk: &Jwk, algorithm: Algorithm) -> Result<DecodingKey, ProtocolError> {
    if jwk
        .common
        .public_key_use
        .as_ref()
        .is_some_and(|usage| *usage != PublicKeyUse::Signature)
    {
        return Err(refused(
            "the identity token's signing key is not published for signatures",
        ));
    }
    if let Some(operations) = &jwk.common.key_operations
        && !operations
            .iter()
            .any(|operation| operation == &KeyOperations::Verify)
    {
        return Err(refused(
            "the identity token's signing key cannot verify signatures",
        ));
    }
    if let Some(declared) = jwk.common.key_algorithm
        && declared != KeyAlgorithm::from(algorithm)
    {
        return Err(refused(
            "the identity token's signing key declares another algorithm",
        ));
    }
    let shaped = match (&jwk.algorithm, algorithm) {
        (AlgorithmParameters::RSA(_), Algorithm::RS256) => true,
        (AlgorithmParameters::EllipticCurve(params), Algorithm::ES256) => {
            params.curve == EllipticCurve::P256
        }
        (AlgorithmParameters::EllipticCurve(params), Algorithm::ES384) => {
            params.curve == EllipticCurve::P384
        }
        _ => false,
    };
    if !shaped {
        return Err(refused(
            "the identity token's signing key cannot verify its algorithm",
        ));
    }

    DecodingKey::from_jwk(jwk).map_err(|_| refused("the identity token's signing key is not valid"))
}

/// Maps one `jsonwebtoken` failure onto a local classification.
fn classify_token_error(error: &jsonwebtoken::errors::Error) -> ProtocolError {
    use jsonwebtoken::errors::ErrorKind;

    match error.kind() {
        ErrorKind::InvalidSignature | ErrorKind::InvalidAlgorithm => {
            refused("the identity token's signature is not valid")
        }
        ErrorKind::InvalidAudience => refused("the identity token is issued for another client"),
        ErrorKind::MissingRequiredClaim(_)
        | ErrorKind::InvalidClaimFormat(_)
        | ErrorKind::InvalidToken => refused("the identity token's claims are not valid"),
        ErrorKind::ExpiredSignature => refused("the identity token has expired"),
        ErrorKind::ImmatureSignature => refused("the identity token is not valid yet"),
        _ => refused("the identity token is not valid"),
    }
}

/// Maximum `jwks_uri` entries held by one deployment's [`JwksCache`].
const MAX_JWKS_CACHE_ENTRIES: usize = 64;

/// One provider's signing keys and when they were fetched.
struct CachedKeys {
    /// When the keys were fetched.
    fetched: Instant,
    /// The public keys the provider published.
    keys: Vec<Jwk>,
}

/// Bounded per-deployment signing-key cache keyed by `jwks_uri`.
///
/// Owned by [`super::ExternalSignIn`] so distinct Control Plane instances with
/// different egress policies never share cached keys and memory stays bounded.
pub struct JwksCache {
    entries: tokio::sync::Mutex<HashMap<String, CachedKeys>>,
    max_entries: usize,
    ttl: Duration,
}

impl Default for JwksCache {
    fn default() -> Self {
        Self::new()
    }
}

impl JwksCache {
    /// Creates an empty cache with the production entry bound and one-hour TTL.
    #[must_use]
    pub fn new() -> Self {
        Self::with_limits(MAX_JWKS_CACHE_ENTRIES, JWKS_TTL)
    }

    /// Creates an empty cache with an explicit entry limit and TTL.
    #[must_use]
    pub fn with_limits(max_entries: usize, ttl: Duration) -> Self {
        Self {
            entries: tokio::sync::Mutex::new(HashMap::new()),
            max_entries: max_entries.max(1),
            ttl,
        }
    }

    async fn get(&self, url: &str, now: Instant) -> Option<Vec<Jwk>> {
        let mut cache = self.entries.lock().await;
        if let Some(entry) = cache.get(url) {
            if now.saturating_duration_since(entry.fetched) < self.ttl {
                return Some(entry.keys.clone());
            }
            cache.remove(url);
        }
        None
    }

    async fn insert(&self, url: String, keys: Vec<Jwk>, now: Instant) {
        let mut cache = self.entries.lock().await;
        let ttl = self.ttl;
        cache.retain(|_, entry| now.saturating_duration_since(entry.fetched) < ttl);
        if cache.len() >= self.max_entries
            && !cache.contains_key(&url)
            && let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, entry)| entry.fetched)
                .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest_key);
        }
        cache.insert(url, CachedKeys { fetched: now, keys });
    }
}

/// The cached keys of one `jwks_uri`, fetched when the cache entry is stale.
async fn cached_keys(
    client: &reqwest::Client,
    jwks: &JwksCache,
    url: &reqwest::Url,
    egress: &SecurityPolicy,
) -> Result<Vec<Jwk>, ProtocolError> {
    if let Some(keys) = jwks.get(url.as_str(), Instant::now()).await {
        return Ok(keys);
    }

    fetch_keys(client, jwks, url, egress).await
}

/// Fetches one `jwks_uri`, caches its keys, and returns them.
async fn fetch_keys(
    client: &reqwest::Client,
    jwks: &JwksCache,
    url: &reqwest::Url,
    egress: &SecurityPolicy,
) -> Result<Vec<Jwk>, ProtocolError> {
    require_endpoint(url, "the signing key endpoint", egress)?;
    let response = client
        .get(url.clone())
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| ProtocolError::Unreachable)?;
    let value = answer_json(response, "the signing key endpoint", MAX_JWKS_BYTES).await?;
    let set = serde_json::from_value::<JwkSet>(value)
        .map_err(|_| refused("the signing key set is not valid"))?;
    if set.keys.is_empty() {
        return Err(refused("the signing key set is empty"));
    }
    jwks.insert(url.as_str().to_owned(), set.keys.clone(), Instant::now())
        .await;

    Ok(set.keys)
}

/// One GET whose answer must be JSON, under the outbound and size rules.
async fn get_json(
    client: &reqwest::Client,
    url: reqwest::Url,
    egress: &SecurityPolicy,
    what: &str,
) -> Result<Value, ProtocolError> {
    require_endpoint(&url, what, egress)?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| ProtocolError::Unreachable)?;

    answer_json(response, what, MAX_ANSWER_BYTES).await
}

/// Reads one answer's JSON, refusing a server error, a non-2xx status, an
/// unreadable body, an oversized body, or invalid JSON.
async fn answer_json(
    response: reqwest::Response,
    what: &str,
    limit: usize,
) -> Result<Value, ProtocolError> {
    let status = response.status();
    if !status.is_success() {
        if status.is_server_error() {
            return Err(ProtocolError::Unreachable);
        }
        return Err(refused(format!(
            "{what} answered with status {}",
            status.as_u16()
        )));
    }
    let body = read_capped(response, limit).await?;
    serde_json::from_slice(&body).map_err(|_| refused(format!("{what}'s answer is not valid JSON")))
}

/// Reads one answer body under the size cap.
async fn read_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, ProtocolError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ProtocolError::Unreachable)?
    {
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(refused("the identity provider's answer is too large"));
        }
        body.extend_from_slice(&chunk);
    }

    Ok(body)
}

/// One optional string field of a JSON object, refused when it is another type.
fn optional_string(
    object: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<String>, ProtocolError> {
    match object.get(field) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(refused(format!("{field} is not text"))),
    }
}

/// Whether one JSON value says true or false.
///
/// Providers spell a boolean three ways: as a boolean, as the strings
/// "true"/"false", and as `1`/`0` — Microsoft publishes `xms_edov` as `1`, and
/// some providers publish `email_verified` as text. Every spelling carries the
/// same fact, and any other value means the provider declared nothing usable.
fn flexible_bool(value: Option<&Value>) -> Option<bool> {
    const TRUE: [&str; 2] = ["true", "1"];
    const FALSE: [&str; 2] = ["false", "0"];

    match value? {
        Value::Bool(value) => Some(*value),
        Value::String(value) if TRUE.iter().any(|word| value.eq_ignore_ascii_case(word)) => {
            Some(true)
        }
        Value::String(value) if FALSE.iter().any(|word| value.eq_ignore_ascii_case(word)) => {
            Some(false)
        }
        Value::Number(number) => match number.as_i64() {
            Some(1) => Some(true),
            Some(0) => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// Deserializes a claim that may be a boolean, the strings "true"/"false", or
/// absent.
fn optional_flexible_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;

    Ok(flexible_bool(value.as_ref()))
}

/// Parses one absolute URL.
fn parse_url(text: &str, what: &str) -> Result<reqwest::Url, ProtocolError> {
    reqwest::Url::parse(text).map_err(|_| refused(format!("{what} is not a valid address")))
}

/// Parses one issuer identifier: a URL that carries no query or fragment.
fn parse_identifier(
    text: &str,
    what: &str,
    egress: &SecurityPolicy,
) -> Result<reqwest::Url, ProtocolError> {
    let url = parse_url(text, what)?;
    if url.query().is_some() {
        return Err(refused(format!("{what} must carry no query")));
    }
    require_endpoint(&url, what, egress)?;

    Ok(url)
}

/// Accepts one address under the transport rule, the outbound policy, and the
/// requirement that it carries no credentials or fragment.
fn require_endpoint(
    url: &reqwest::Url,
    what: &str,
    egress: &SecurityPolicy,
) -> Result<(), ProtocolError> {
    require_transport(url, what, egress)?;
    // reqwest connects an IP literal without calling the DNS resolver, so the
    // literal itself must pass the deployment's address policy.
    if !egress.allow_private_endpoints
        && !endpoint_is_allowed(egress, url.host_str().unwrap_or_default(), false)
    {
        return Err(refused(format!(
            "{what} is not allowed by the deployment's outbound policy"
        )));
    }

    Ok(())
}

/// Accepts one address under the transport rule, with no credentials and no
/// fragment.
///
/// HTTPS is the only transport a deployment reaches, except for one address
/// that is this machine's own loopback and only where the deployment admits
/// private endpoints. A deployment that refuses them refuses loopback over TLS
/// too: the browser must not be redirected to it, and the client must not send
/// it a client secret or an authorization code.
fn require_transport(
    url: &reqwest::Url,
    what: &str,
    egress: &SecurityPolicy,
) -> Result<(), ProtocolError> {
    let transport = match url.scheme() {
        "https" => url.has_host() && (egress.allow_private_endpoints || !is_loopback(url)),
        "http" => egress.allow_private_endpoints && url.has_host() && is_loopback(url),
        _ => false,
    };
    if !transport
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(refused(format!(
            "{what} must be an https:// address, or http:// on a loopback address where the \
             deployment admits private endpoints, with no credentials or fragment"
        )));
    }

    Ok(())
}

/// Whether the URL's host is this machine.
fn is_loopback(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    // A trailing dot names the same host; `localhost.` must not slip past the
    // rule as an ordinary name.
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }

    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .is_ok_and(|address| match address {
            // `::ffff:127.0.0.1` reaches the same loopback interface.
            std::net::IpAddr::V6(address) => address.to_canonical().is_loopback(),
            std::net::IpAddr::V4(address) => address.is_loopback(),
        })
}

/// Whether two issuer identifiers name the same provider.
///
/// OIDC Discovery compares the identifiers as strings; the one tolerated
/// difference is a trailing slash, which some providers add to an issuer they
/// publish elsewhere. A different scheme, host, port, path, or user
/// information always names another provider.
fn same_issuer(one: &str, other: &str) -> bool {
    if one == other {
        return true;
    }
    let (Ok(one), Ok(other)) = (reqwest::Url::parse(one), reqwest::Url::parse(other)) else {
        return false;
    };
    if !one.username().is_empty()
        || one.password().is_some()
        || one.query().is_some()
        || one.fragment().is_some()
        || !other.username().is_empty()
        || other.password().is_some()
        || other.query().is_some()
        || other.fragment().is_some()
    {
        return false;
    }

    one.as_str().trim_end_matches('/') == other.as_str().trim_end_matches('/')
}

/// Whether a discovery document's published issuer answers the issuer asked
/// for.
///
/// A Microsoft sentinel publishes either a concrete tenant or the tenant
/// template in place of the sentinel it was asked for. `consumers` answers with
/// the consumer tenant, while `common` and `organizations` answer with the
/// template. The substitution belongs to discovery only, because a signed
/// `id_token` carries the concrete tenant in `tid`.
fn discovery_issuer_matches(published: &str, requested: &str) -> bool {
    if same_issuer(published, requested) {
        return true;
    }
    let (Ok(published), Ok(requested)) = (
        reqwest::Url::parse(published),
        reqwest::Url::parse(requested),
    ) else {
        return false;
    };
    microsoft_published_tenant(&published, &requested)
        || microsoft_sentinel_issuer(&published, &requested)
        || microsoft_sentinel_issuer(&requested, &published)
}

/// The tenant segment Microsoft's multi-tenant discovery document publishes.
///
/// Parsed as a URL the braces arrive percent-encoded, so both spellings of the
/// template name the same document.
const MICROSOFT_TENANT_TEMPLATE: &str = "{tenantid}";
const MICROSOFT_TENANT_TEMPLATE_ENCODED: &str = "%7Btenantid%7D";

/// Whether one issuer is the published template of the other's sentinel.
///
/// Both addresses are compared whole: a query, a fragment, user information, or
/// a port names something other than the issuer, so none of them may ride along
/// on a template substitution.
fn microsoft_sentinel_issuer(published: &reqwest::Url, requested: &reqwest::Url) -> bool {
    if published.scheme() != "https"
        || requested.scheme() != "https"
        || published.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || requested.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || published.port().is_some()
        || requested.port().is_some()
        || published.query().is_some()
        || requested.query().is_some()
        || published.fragment().is_some()
        || requested.fragment().is_some()
        || !published.username().is_empty()
        || !requested.username().is_empty()
        || published.password().is_some()
        || requested.password().is_some()
    {
        return false;
    }
    let (Some(published), Some(requested)) = (
        published
            .path_segments()
            .map(|segments| segments.collect::<Vec<_>>()),
        requested
            .path_segments()
            .map(|segments| segments.collect::<Vec<_>>()),
    ) else {
        return false;
    };
    published.len() == 2
        && requested.len() == 2
        && (published[0] == MICROSOFT_TENANT_TEMPLATE
            || published[0] == MICROSOFT_TENANT_TEMPLATE_ENCODED)
        // Only a sentinel is answered with the template; a tenant the
        // configuration named must answer with that tenant.
        && matches!(requested[0], "common" | "organizations" | "consumers")
        && published[1] == "v2.0"
        && requested[1] == "v2.0"
}

/// Whether a published issuer names the tenant `consumers` stands for.
///
/// `consumers` is the one sentinel that publishes a concrete tenant instead of
/// the template, and that tenant is always the consumer one. `common` and
/// `organizations` publish the template, which [`microsoft_sentinel_issuer`]
/// accepts; anything else is another provider.
fn microsoft_published_tenant(published: &reqwest::Url, requested: &reqwest::Url) -> bool {
    if published.scheme() != "https"
        || requested.scheme() != "https"
        || published.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || requested.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || published.port().is_some()
        || requested.port().is_some()
        || published.query().is_some()
        || requested.query().is_some()
        || published.fragment().is_some()
        || requested.fragment().is_some()
        || !published.username().is_empty()
        || !requested.username().is_empty()
        || published.password().is_some()
        || requested.password().is_some()
    {
        return false;
    }
    let (Some(published), Some(requested)) = (
        published
            .path_segments()
            .map(|segments| segments.collect::<Vec<_>>()),
        requested
            .path_segments()
            .map(|segments| segments.collect::<Vec<_>>()),
    ) else {
        return false;
    };
    if published.len() != 2
        || requested.len() != 2
        || published[1] != "v2.0"
        || requested[1] != "v2.0"
    {
        return false;
    }
    let published_tenant = published[0];
    if !neha::config::is_tenant_id(published_tenant) {
        return false;
    }
    requested[0] == "consumers" && published_tenant == MICROSOFT_CONSUMER_TENANT_ID
}

/// The GitHub OAuth 2.0 endpoints one sign-in calls.
#[derive(Clone, Debug)]
pub struct GitHubEndpoints {
    /// Where the browser starts the authorization request.
    pub authorize: String,
    /// Where a code is exchanged for an access token.
    pub token: String,
    /// The authenticated user's profile.
    pub user: String,
    /// The authenticated user's email addresses.
    pub emails: String,
}

impl Default for GitHubEndpoints {
    fn default() -> Self {
        Self {
            authorize: GITHUB_AUTHORIZE.to_owned(),
            token: GITHUB_TOKEN.to_owned(),
            user: GITHUB_USER.to_owned(),
            emails: GITHUB_EMAILS.to_owned(),
        }
    }
}

/// The stable facts one GitHub sign-in establishes.
#[derive(Clone, PartialEq, Eq)]
pub struct GitHubUser {
    /// The numeric account id as text; `login` is mutable and never the subject.
    pub subject: String,
    /// The account's current login name.
    pub login: String,
    /// The profile's display name, when it has one.
    pub name: Option<String>,
}

impl std::fmt::Debug for GitHubUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubUser")
            .field("subject", &"<redacted>")
            .field("login", &self.login)
            .field("name", &self.name.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Builds the URL the browser opens for a GitHub authorization request.
///
/// GitHub's OAuth 2.0 authorization takes no nonce. Its code exchange ignores
/// the PKCE verifier, and the challenge still rides along so a server that
/// adopts PKCE binds the code to this browser without a change here.
pub async fn github_authorize_url(
    request: &AuthorizeRequest<'_>,
    endpoints: &GitHubEndpoints,
    egress: &SecurityPolicy,
) -> Result<String, ProtocolError> {
    let mut url = parse_url(&endpoints.authorize, "the authorization endpoint")?;
    require_transport(&url, "the authorization endpoint", egress)?;
    {
        let mut parameters = url.query_pairs_mut();
        parameters.append_pair("response_type", "code");
        parameters.append_pair("client_id", request.client_id);
        parameters.append_pair("redirect_uri", request.redirect_uri);
        if !request.scopes.is_empty() {
            parameters.append_pair("scope", &request.scopes.join(" "));
        }
        parameters.append_pair("state", request.state);
        // GitHub's OAuth 2.0 endpoints ignore PKCE, and sending it costs
        // nothing; an authorization server that adopts it then binds the code
        // to this browser without a code change here.
        parameters.append_pair("code_challenge", request.code_challenge);
        parameters.append_pair("code_challenge_method", "S256");
    }

    Ok(url.to_string())
}

/// Exchanges one GitHub authorization code for an access token.
#[allow(clippy::too_many_arguments)] // The wire request has this shape.
pub async fn github_exchange_code(
    client: &reqwest::Client,
    endpoints: &GitHubEndpoints,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
    egress: &SecurityPolicy,
) -> Result<String, ProtocolError> {
    let url = parse_url(&endpoints.token, "the GitHub token endpoint")?;
    require_endpoint(&url, "the GitHub token endpoint", egress)?;
    let response = client
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(&[
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", redirect_uri),
            ("code", code),
            ("code_verifier", verifier),
        ])
        .send()
        .await
        .map_err(|_| ProtocolError::Unreachable)?;
    let value = answer_json(response, "the GitHub token endpoint", MAX_ANSWER_BYTES).await?;
    let tokens = value
        .as_object()
        .ok_or_else(|| refused("the GitHub token endpoint's answer is not a JSON object"))?;
    let token = tokens
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| refused("GitHub returned no access token"))?;

    Ok(token.to_owned())
}

/// Reads the authenticated GitHub profile.
pub async fn github_user(
    client: &reqwest::Client,
    endpoints: &GitHubEndpoints,
    access_token: &str,
    egress: &SecurityPolicy,
) -> Result<GitHubUser, ProtocolError> {
    let value = github_get_json(client, &endpoints.user, access_token, egress).await?;
    let profile = value
        .as_object()
        .ok_or_else(|| refused("GitHub's user answer is not a JSON object"))?;
    let id = profile
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| refused("GitHub's user answer names no account"))?;
    let login = profile
        .get("login")
        .and_then(Value::as_str)
        .filter(|login| !login.is_empty())
        .ok_or_else(|| refused("GitHub's user answer names no login"))?;
    let name = profile
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty());

    Ok(GitHubUser {
        subject: id.to_string(),
        login: login.to_owned(),
        name: name.map(str::to_owned),
    })
}

/// Reads the verified primary email of the authenticated GitHub account.
pub async fn github_primary_verified_email(
    client: &reqwest::Client,
    endpoints: &GitHubEndpoints,
    access_token: &str,
    egress: &SecurityPolicy,
) -> Result<Option<String>, ProtocolError> {
    let value = github_get_json(client, &endpoints.emails, access_token, egress).await?;
    let emails = value
        .as_array()
        .ok_or_else(|| refused("GitHub's email answer is not a JSON array"))?;
    for entry in emails {
        let Some(address) = entry.as_object() else {
            continue;
        };
        let primary = flexible_bool(address.get("primary"));
        let verified = flexible_bool(address.get("verified"));
        if primary != Some(true) || verified != Some(true) {
            continue;
        }
        if let Some(email) = address
            .get("email")
            .and_then(Value::as_str)
            .filter(|email| !email.is_empty())
        {
            return Ok(Some(email.to_owned()));
        }
    }

    Ok(None)
}

/// One authenticated GitHub GET whose answer must be JSON.
async fn github_get_json(
    client: &reqwest::Client,
    endpoint: &str,
    access_token: &str,
    egress: &SecurityPolicy,
) -> Result<Value, ProtocolError> {
    let url = parse_url(endpoint, "the GitHub endpoint")?;
    require_endpoint(&url, "the GitHub endpoint", egress)?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|_| ProtocolError::Unreachable)?;

    answer_json(response, "the GitHub endpoint", MAX_ANSWER_BYTES).await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::{Form, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse as _, Response};
    use axum::routing::{get, post};
    use jsonwebtoken::{EncodingKey, Header as JwtHeader, encode};
    use p256::elliptic_curve::sec1::ToSec1Point as _;
    use p256::pkcs8::EncodePrivateKey as _;
    use rsa::pkcs1::DecodeRsaPrivateKey as _;
    use rsa::traits::PublicKeyParts as _;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use sha2::Sha256;
    use tokio::net::TcpListener;

    use super::*;
    use std::sync::OnceLock;

    async fn verify_id_token(
        client: &reqwest::Client,
        endpoints: &OidcEndpoints,
        token: &str,
        rules: &IdTokenRules<'_>,
        access_token: Option<&str>,
        egress: &SecurityPolicy,
    ) -> Result<Identity, ProtocolError> {
        super::verify_id_token(
            client,
            &JwksCache::new(),
            endpoints,
            token,
            rules,
            access_token,
            egress,
        )
        .await
    }

    /// The client identifier every test token is issued for.
    const AUDIENCE: &str = "neha-test-client";

    /// The nonce every test sign-in starts with.
    const NONCE: &str = "nonce-abc";

    /// One request the fake provider received.
    #[derive(Clone, Debug, Default)]
    struct Recorded {
        path: String,
        user_agent: Option<String>,
        accept: Option<String>,
        authorization: Option<String>,
        form: TokenForm,
    }

    /// The form fields both token endpoints accept.
    #[derive(Clone, Debug, Default, Deserialize)]
    struct TokenForm {
        grant_type: Option<String>,
        client_id: Option<String>,
        client_secret: Option<String>,
        redirect_uri: Option<String>,
        code: Option<String>,
        code_verifier: Option<String>,
    }

    /// The answers one fake provider scripts.
    struct FakeState {
        base: String,
        published_issuer: String,
        discovery_document: Option<Value>,
        jwks: Value,
        jwks_fetches: usize,
        token: Value,
        token_status: u16,
        token_failure: String,
        userinfo: Value,
        userinfo_status: u16,
        github_user: Value,
        github_emails: Value,
        requests: Vec<Recorded>,
    }

    type Fake = Arc<Mutex<FakeState>>;

    fn header(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }

    fn record(state: &mut FakeState, path: &str, headers: &HeaderMap, form: TokenForm) {
        state.requests.push(Recorded {
            path: path.to_owned(),
            user_agent: header(headers, reqwest::header::USER_AGENT),
            accept: header(headers, reqwest::header::ACCEPT),
            authorization: header(headers, reqwest::header::AUTHORIZATION),
            form,
        });
    }

    async fn fake_discovery(State(state): State<Fake>, headers: HeaderMap) -> Response {
        let mut state = state.lock().expect("the fake provider state");
        record(
            &mut state,
            "/.well-known/openid-configuration",
            &headers,
            TokenForm::default(),
        );
        let base = state.base.clone();
        let published = state.published_issuer.clone();
        let document = state.discovery_document.clone().unwrap_or_else(|| {
            json!({
                "issuer": published,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "jwks_uri": format!("{base}/jwks"),
                "userinfo_endpoint": format!("{base}/userinfo"),
            })
        });
        drop(state);

        axum::Json(document).into_response()
    }

    async fn fake_jwks(State(state): State<Fake>, headers: HeaderMap) -> Response {
        let mut state = state.lock().expect("the fake provider state");
        state.jwks_fetches += 1;
        let keys = state.jwks.clone();
        record(&mut state, "/jwks", &headers, TokenForm::default());
        drop(state);

        axum::Json(keys).into_response()
    }

    async fn fake_token(
        State(state): State<Fake>,
        headers: HeaderMap,
        Form(form): Form<TokenForm>,
    ) -> Response {
        let mut state = state.lock().expect("the fake provider state");
        let status = state.token_status;
        let body = state.token.clone();
        let failure = state.token_failure.clone();
        record(&mut state, "/token", &headers, form);
        drop(state);

        if status != 200 {
            return (
                StatusCode::from_u16(status).expect("a scripted status"),
                failure,
            )
                .into_response();
        }

        axum::Json(body).into_response()
    }

    async fn fake_userinfo(State(state): State<Fake>, headers: HeaderMap) -> Response {
        let mut state = state.lock().expect("the fake provider state");
        let status = state.userinfo_status;
        let body = state.userinfo.clone();
        record(&mut state, "/userinfo", &headers, TokenForm::default());
        drop(state);

        if status != 200 {
            return StatusCode::from_u16(status)
                .expect("a scripted status")
                .into_response();
        }

        axum::Json(body).into_response()
    }

    async fn fake_github_user(State(state): State<Fake>, headers: HeaderMap) -> Response {
        let mut state = state.lock().expect("the fake provider state");
        let body = state.github_user.clone();
        record(&mut state, "/user", &headers, TokenForm::default());
        drop(state);

        axum::Json(body).into_response()
    }

    async fn fake_github_emails(State(state): State<Fake>, headers: HeaderMap) -> Response {
        let mut state = state.lock().expect("the fake provider state");
        let body = state.github_emails.clone();
        record(&mut state, "/user/emails", &headers, TokenForm::default());
        drop(state);

        axum::Json(body).into_response()
    }

    /// A loopback provider whose answers one test scripts.
    struct FakeIdp {
        state: Fake,
        task: tokio::task::JoinHandle<()>,
    }

    impl FakeIdp {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("a fake provider listener");
            let address = listener.local_addr().expect("a fake provider address");
            let base = format!("http://{address}");
            let state: Fake = Arc::new(Mutex::new(FakeState {
                base: base.clone(),
                published_issuer: base,
                discovery_document: None,
                jwks: json!({ "keys": [] }),
                jwks_fetches: 0,
                token: json!({}),
                token_status: 200,
                token_failure: String::new(),
                userinfo: json!({}),
                userinfo_status: 200,
                github_user: json!({}),
                github_emails: json!([]),
                requests: Vec::new(),
            }));
            let router = Router::new()
                .route("/.well-known/openid-configuration", get(fake_discovery))
                .route("/jwks", get(fake_jwks))
                .route("/token", post(fake_token))
                .route("/userinfo", get(fake_userinfo))
                .route("/user", get(fake_github_user))
                .route("/user/emails", get(fake_github_emails))
                .with_state(Arc::clone(&state));
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });

            Self { state, task }
        }

        fn issuer(&self) -> String {
            self.state
                .lock()
                .expect("the fake provider state")
                .base
                .clone()
        }

        fn endpoints(&self) -> OidcEndpoints {
            let base = self.issuer();

            OidcEndpoints {
                issuer: base.clone(),
                authorization_endpoint: format!("{base}/authorize"),
                token_endpoint: format!("{base}/token"),
                jwks_uri: format!("{base}/jwks"),
                userinfo_endpoint: Some(format!("{base}/userinfo")),
            }
        }

        fn endpoints_without_userinfo(&self) -> OidcEndpoints {
            OidcEndpoints {
                userinfo_endpoint: None,
                ..self.endpoints()
            }
        }

        fn set_published_issuer(&self, issuer: &str) {
            self.state
                .lock()
                .expect("the fake provider state")
                .published_issuer = issuer.to_owned();
        }

        fn set_discovery_document(&self, document: Value) {
            self.state
                .lock()
                .expect("the fake provider state")
                .discovery_document = Some(document);
        }

        fn set_jwks(&self, jwks: Value) {
            self.state.lock().expect("the fake provider state").jwks = jwks;
        }

        fn jwks_fetches(&self) -> usize {
            self.state
                .lock()
                .expect("the fake provider state")
                .jwks_fetches
        }

        fn set_token(&self, token: Value) {
            self.state.lock().expect("the fake provider state").token = token;
        }

        fn set_token_status(&self, status: u16) {
            self.state
                .lock()
                .expect("the fake provider state")
                .token_status = status;
        }

        fn set_token_failure(&self, text: &str) {
            self.state
                .lock()
                .expect("the fake provider state")
                .token_failure = text.to_owned();
        }

        fn set_userinfo(&self, userinfo: Value) {
            self.state.lock().expect("the fake provider state").userinfo = userinfo;
        }

        fn set_userinfo_status(&self, status: u16) {
            self.state
                .lock()
                .expect("the fake provider state")
                .userinfo_status = status;
        }

        fn set_github_user(&self, user: Value) {
            self.state
                .lock()
                .expect("the fake provider state")
                .github_user = user;
        }

        fn set_github_emails(&self, emails: Value) {
            self.state
                .lock()
                .expect("the fake provider state")
                .github_emails = emails;
        }

        fn requests_to(&self, path: &str) -> Vec<Recorded> {
            self.state
                .lock()
                .expect("the fake provider state")
                .requests
                .iter()
                .filter(|request| request.path == path)
                .cloned()
                .collect()
        }
    }

    impl Drop for FakeIdp {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// One outbound proxy that records the target each request names.
    struct FakeProxy {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    async fn fake_proxy(
        axum::extract::State(requests): axum::extract::State<Arc<Mutex<Vec<String>>>>,
        uri: axum::http::Uri,
    ) -> Response {
        requests
            .lock()
            .expect("the fake proxy state")
            .push(uri.to_string());

        axum::Json(json!({ "via": "proxy" })).into_response()
    }

    impl FakeProxy {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("a fake proxy listener");
            let address = listener.local_addr().expect("a fake proxy address");
            let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let router = Router::new()
                .fallback(axum::routing::any(fake_proxy))
                .with_state(Arc::clone(&requests));
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, router).await;
            });

            Self {
                base: format!("http://{address}"),
                requests,
                task,
            }
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().expect("the fake proxy state").clone()
        }
    }

    impl Drop for FakeProxy {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    /// One signing key the fake provider publishes.
    struct TestKey {
        kid: &'static str,
        encoding: EncodingKey,
        jwk: Value,
    }

    /// The RSA-2048 key every RS256 case signs with.
    fn rsa_key() -> &'static TestKey {
        static KEY: OnceLock<TestKey> = OnceLock::new();

        KEY.get_or_init(|| {
            let der = crate::test_keys::RSA_2048_PKCS1_DER;
            let private = rsa::PrivateKey::from_pkcs1_der(der).expect("a test RSA key");

            TestKey {
                kid: "rsa-1",
                encoding: EncodingKey::from_rsa_der(der),
                jwk: json!({
                    "kty": "RSA",
                    "use": "sig",
                    "alg": "RS256",
                    "kid": "rsa-1",
                    "n": URL_SAFE_NO_PAD.encode(private.n_bytes()),
                    "e": URL_SAFE_NO_PAD.encode(private.e_bytes()),
                }),
            }
        })
    }

    /// The deterministic P-256 key every ES256 case signs with.
    fn ec_key() -> &'static TestKey {
        static KEY: OnceLock<TestKey> = OnceLock::new();

        KEY.get_or_init(|| {
            // A fixed scalar keeps the suite deterministic. This key protects
            // nothing: it is public test material.
            let secret = p256::SecretKey::from_slice(&[0x42; 32]).expect("a test P-256 key");
            let point = secret.public_key().to_sec1_point(false);
            let pkcs8 = secret.to_pkcs8_der().expect("a PKCS#8 key");

            TestKey {
                kid: "ec-1",
                encoding: EncodingKey::from_ec_der(pkcs8.as_bytes()),
                jwk: json!({
                    "kty": "EC",
                    "crv": "P-256",
                    "use": "sig",
                    "alg": "ES256",
                    "kid": "ec-1",
                    "x": URL_SAFE_NO_PAD.encode(&point.x().expect("the x coordinate")[..]),
                    "y": URL_SAFE_NO_PAD.encode(&point.y().expect("the y coordinate")[..]),
                }),
            }
        })
    }

    /// The claims of a token that should verify.
    fn claims(issuer: &str, now: i64) -> Value {
        json!({
            "iss": issuer,
            "aud": AUDIENCE,
            "sub": "subject-1",
            "iat": now,
            "exp": now + 300,
            "nonce": NONCE,
            "email": "person@example.com",
            "email_verified": true,
            "name": "Person Example",
        })
    }

    /// The rules a token from one fake provider is checked under.
    fn rules(issuer: &str, now: i64) -> IdTokenRules<'_> {
        IdTokenRules {
            expected_issuer: issuer,
            audience: AUDIENCE,
            nonce: Some(NONCE),
            microsoft_tenant: None,
            require_email: true,
            now,
        }
    }

    /// The rules a Microsoft token of one tenant mode is checked under.
    fn microsoft_rules(
        expected_issuer: &str,
        mode: MicrosoftTenantMode,
        now: i64,
    ) -> IdTokenRules<'_> {
        IdTokenRules {
            microsoft_tenant: Some(mode),
            ..rules(expected_issuer, now)
        }
    }

    /// The claims of a token Microsoft signed for one tenant.
    fn microsoft_claims(tenant: &str, now: i64) -> Value {
        json!({
            "iss": format!("https://login.microsoftonline.com/{tenant}/v2.0"),
            "aud": AUDIENCE,
            "sub": "subject-1",
            "iat": now,
            "exp": now + 300,
            "nonce": NONCE,
            "tid": tenant,
            "email": "person@example.com",
            "name": "Person Example",
        })
    }

    /// The client request config every test may use.
    fn client() -> reqwest::Client {
        build_client(&egress()).expect("the test sign-in client")
    }

    /// The outbound policy a Local deployment or a test uses.
    fn egress() -> SecurityPolicy {
        SecurityPolicy {
            allow_private_endpoints: true,
            ..SecurityPolicy::default()
        }
    }

    /// The outbound policy a hosted deployment uses.
    fn hosted_egress() -> SecurityPolicy {
        SecurityPolicy {
            allow_private_endpoints: false,
            ..SecurityPolicy::default()
        }
    }

    /// One signed identity token.
    fn id_token(key: &TestKey, algorithm: Algorithm, claims: &Value) -> String {
        let mut header = JwtHeader::new(algorithm);
        header.kid = Some(key.kid.to_owned());

        encode(&header, claims, &key.encoding).expect("a signed identity token")
    }

    /// A real `alg: none` token: header and claims, signed by nobody.
    fn unsigned_token(claims: &Value) -> String {
        let header = json!({ "alg": "none", "typ": "JWT" });

        format!(
            "{}.{}.",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).expect("a header")),
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).expect("claims"))
        )
    }

    /// A real HS256 token signed with a shared secret the provider never
    /// published: the algorithm-confusion attack a public-key verifier refuses.
    fn hmac_token(claims: &Value) -> String {
        let key = EncodingKey::from_secret(b"a shared secret the provider never published")
            .expect("a test secret");

        encode(&JwtHeader::new(Algorithm::HS256), claims, &key).expect("a signed HMAC token")
    }

    #[tokio::test]
    async fn discovery_reads_the_published_endpoints() {
        let idp = FakeIdp::start().await;
        idp.set_published_issuer(&format!("{}/", idp.issuer()));

        let endpoints = discover(&client(), &idp.issuer(), &egress())
            .await
            .expect("the discovery document");
        assert_eq!(endpoints.issuer, format!("{}/", idp.issuer()));
        assert_eq!(
            endpoints.authorization_endpoint,
            format!("{}/authorize", idp.issuer())
        );
        assert_eq!(endpoints.token_endpoint, format!("{}/token", idp.issuer()));
        assert_eq!(endpoints.jwks_uri, format!("{}/jwks", idp.issuer()));
        assert_eq!(
            endpoints.userinfo_endpoint,
            Some(format!("{}/userinfo", idp.issuer()))
        );
        let requests = idp.requests_to("/.well-known/openid-configuration");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].user_agent.as_deref(), Some(USER_AGENT));
        assert_eq!(requests[0].accept.as_deref(), Some("application/json"));
    }

    #[test]
    fn a_microsoft_sentinel_issuer_accepts_the_published_tenant_template() {
        let template = "https://login.microsoftonline.com/{tenantid}/v2.0";
        for sentinel in [
            "https://login.microsoftonline.com/common/v2.0",
            "https://login.microsoftonline.com/organizations/v2.0",
            "https://login.microsoftonline.com/consumers/v2.0",
        ] {
            assert!(discovery_issuer_matches(template, sentinel), "{sentinel}");
            assert!(discovery_issuer_matches(sentinel, template), "{sentinel}");
            // The substitution belongs to discovery: a signed token is compared
            // strictly, and its tenant comes from `tid`.
            assert!(!same_issuer(template, sentinel), "{sentinel}");
        }
        // A concrete tenant is its own issuer and keeps matching itself.
        let tenant = "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0";
        assert!(same_issuer(tenant, tenant));
        // A configured tenant is never answered with the template.
        assert!(!discovery_issuer_matches(template, tenant));
        assert!(!discovery_issuer_matches(tenant, template));
        assert!(discovery_issuer_matches(tenant, tenant));
        // A sentinel is answered either with the consumer tenant or with the
        // template: `consumers` names the consumer tenant and nothing else.
        let consumer =
            "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0";
        assert!(discovery_issuer_matches(
            consumer,
            "https://login.microsoftonline.com/consumers/v2.0"
        ));
        assert!(!discovery_issuer_matches(
            tenant,
            "https://login.microsoftonline.com/consumers/v2.0"
        ));
        // `common` and `organizations` publish the template and nothing else, so
        // a concrete organization answer is not one of their issuers.
        for sentinel in ["common", "organizations"] {
            let requested = format!("https://login.microsoftonline.com/{sentinel}/v2.0");
            assert!(!discovery_issuer_matches(tenant, &requested), "{sentinel}");
            assert!(
                !discovery_issuer_matches(consumer, &requested),
                "{sentinel}"
            );
            assert!(
                discovery_issuer_matches(template, &requested),
                "{sentinel} publishes the template"
            );
        }
        // Another host, another API version, or an extra segment is another
        // provider.
        assert!(!discovery_issuer_matches(
            "https://login.example.com/{tenantid}/v2.0",
            "https://login.example.com/common/v2.0"
        ));
        assert!(!discovery_issuer_matches(
            "https://login.microsoftonline.com/{tenantid}/v1.0",
            "https://login.microsoftonline.com/common/v2.0"
        ));
        assert!(!discovery_issuer_matches(
            "https://login.microsoftonline.com/{tenantid}/v2.0/extra",
            "https://login.microsoftonline.com/common/v2.0"
        ));
        assert!(!discovery_issuer_matches(
            "http://login.microsoftonline.com/{tenantid}/v2.0",
            "http://login.microsoftonline.com/common/v2.0"
        ));
        // The substitution never carries extra addressing: a query, a fragment,
        // user information, or a port names something other than the issuer.
        for (published, requested) in [
            (
                "https://login.microsoftonline.com/{tenantid}/v2.0?x=1",
                "https://login.microsoftonline.com/common/v2.0",
            ),
            (
                "https://login.microsoftonline.com/{tenantid}/v2.0#x",
                "https://login.microsoftonline.com/common/v2.0",
            ),
            (
                "https://login.microsoftonline.com/{tenantid}/v2.0",
                "https://login.microsoftonline.com/common/v2.0?x=1",
            ),
            (
                "https://user:secret@login.microsoftonline.com/{tenantid}/v2.0",
                "https://login.microsoftonline.com/common/v2.0",
            ),
            (
                "https://login.microsoftonline.com:8443/{tenantid}/v2.0",
                "https://login.microsoftonline.com/common/v2.0",
            ),
        ] {
            assert!(
                !discovery_issuer_matches(published, requested),
                "{published} vs {requested}"
            );
        }
        // A token's tenant and issuer name each other, under every sentinel.
        for mode in [
            MicrosoftTenantMode::Common,
            MicrosoftTenantMode::Organizations,
        ] {
            assert!(microsoft_tenant_allowed(
                Some("7f1d2c3b-0000-4000-8000-000000000000"),
                "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0",
                mode
            ));
            assert!(!microsoft_tenant_allowed(
                None,
                "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0",
                mode
            ));
            assert!(!microsoft_tenant_allowed(
                Some("7f1d2c3b-0000-4000-8000-000000000000"),
                "https://login.microsoftonline.com/other-tenant/v2.0",
                mode
            ));
        }
    }

    #[tokio::test]
    async fn discovery_refuses_another_issuer() {
        let idp = FakeIdp::start().await;
        idp.set_published_issuer("https://another.example");

        let error = discover(&client(), &idp.issuer(), &egress())
            .await
            .expect_err("a document naming another issuer");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    }

    #[tokio::test]
    async fn discovery_refuses_insecure_and_private_addresses() {
        let idp = FakeIdp::start().await;
        let client = client();

        // Plain HTTP away from loopback is not an endpoint.
        let error = discover(&client, "http://idp.example.test", &egress())
            .await
            .expect_err("a plain-HTTP issuer");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        // An issuer carrying credentials is refused.
        let credentialed = format!("http://user:secret@{}", idp.issuer());
        let error = discover(&client, &credentialed, &egress())
            .await
            .expect_err("an issuer with credentials");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        // A deployment that refuses private endpoints refuses loopback.
        let error = discover(&client, &idp.issuer(), &hosted_egress())
            .await
            .expect_err("a loopback issuer under a hosted policy");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    }

    #[tokio::test]
    async fn discovery_refuses_endpoints_that_break_the_address_rule() {
        let idp = FakeIdp::start().await;
        let base = idp.issuer();
        let document = |token_endpoint: &str, jwks_uri: &str| {
            json!({
                "issuer": base.clone(),
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": token_endpoint,
                "jwks_uri": jwks_uri,
            })
        };

        idp.set_discovery_document(document(
            "http://idp.example.test/token",
            &format!("{base}/jwks"),
        ));
        let error = discover(&client(), &base, &egress())
            .await
            .expect_err("a plain-HTTP token endpoint");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        idp.set_discovery_document(document(
            &format!("{base}/token"),
            &format!("{base}/jwks#hint"),
        ));
        let error = discover(&client(), &base, &egress())
            .await
            .expect_err("a fragment-bearing signing key endpoint");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    }

    #[test]
    fn a_hosted_policy_refuses_cleartext_and_loopback_published_endpoints() {
        // Every address a discovery document publishes is an endpoint, and a
        // deployment that refuses private endpoints refuses this machine: a
        // cleartext or loopback endpoint would send the browser, the client
        // secret, or the authorization code somewhere the policy forbids.
        for (field, what) in [
            ("authorization_endpoint", "the authorization endpoint"),
            ("token_endpoint", "the token endpoint"),
            ("jwks_uri", "the signing key endpoint"),
            ("userinfo_endpoint", "the user information endpoint"),
        ] {
            for endpoint in [
                "http://localhost/x",
                "http://localhost./x",
                "http://127.0.0.1/x",
                "http://127.9.9.9/x",
                "http://[::1]/x",
                "https://localhost/x",
                "https://127.0.0.1/x",
                "http://idp.example.test/x",
            ] {
                let document: serde_json::Map<String, Value> =
                    [(field.to_owned(), json!(endpoint))].into_iter().collect();
                match published_endpoint(&document, field, what, &hosted_egress()) {
                    Err(ProtocolError::Refused(_)) => {}
                    other => panic!("{field} accepted {endpoint}: {other:?}"),
                }
            }
            // The same loopback provider is one Local deployment's own machine.
            let document: serde_json::Map<String, Value> =
                [(field.to_owned(), json!("http://127.0.0.1:8099/x"))]
                    .into_iter()
                    .collect();
            assert!(
                published_endpoint(&document, field, what, &egress()).is_ok(),
                "{field} refused a Local deployment's own provider"
            );
        }
    }

    #[tokio::test]
    async fn an_authorization_url_refuses_an_endpoint_the_deployment_cannot_reach() {
        let scopes = ["openid".to_owned()];
        for endpoint in [
            "http://localhost/authorize",
            "http://127.0.0.1/authorize",
            "https://localhost/authorize",
        ] {
            let request = AuthorizeRequest {
                authorization_endpoint: endpoint,
                client_id: "client-id",
                redirect_uri: "https://neha.example/api/host/oauth/corp/callback",
                scopes: &scopes,
                state: "state",
                nonce: Some(NONCE),
                code_challenge: "challenge",
            };
            assert!(
                authorize_url(&request, &hosted_egress()).is_err(),
                "{endpoint}"
            );
            // A Local deployment signs in with the provider on its own machine.
            assert!(authorize_url(&request, &egress()).is_ok(), "{endpoint}");
        }

        let request = AuthorizeRequest {
            authorization_endpoint: "http://localhost/login/oauth/authorize",
            client_id: "client-id",
            redirect_uri: "https://neha.example/api/host/oauth/github/callback",
            scopes: &[],
            state: "state",
            nonce: None,
            code_challenge: "challenge",
        };
        let endpoints = GitHubEndpoints {
            authorize: "http://localhost/login/oauth/authorize".to_owned(),
            ..GitHubEndpoints::default()
        };
        assert!(
            github_authorize_url(&request, &endpoints, &hosted_egress())
                .await
                .is_err()
        );
    }

    #[test]
    fn the_discovery_address_follows_the_issuers_own_path() {
        for (issuer, expected) in [
            (
                "https://idp.example",
                "https://idp.example/.well-known/openid-configuration",
            ),
            (
                "https://idp.example/",
                "https://idp.example/.well-known/openid-configuration",
            ),
            (
                "https://idp.example/oauth2",
                "https://idp.example/oauth2/.well-known/openid-configuration",
            ),
            (
                "https://idp.example/oauth2/",
                "https://idp.example/oauth2/.well-known/openid-configuration",
            ),
        ] {
            let url = openid_configuration_url(&reqwest::Url::parse(issuer).expect("an issuer"));
            assert_eq!(url.as_str(), expected, "{issuer}");
        }

        // A path that begins with another authority stays on the configured
        // host: `Url::join` would have read it as one.
        let url = openid_configuration_url(
            &reqwest::Url::parse("https://idp.example//another.example").expect("an issuer"),
        );
        assert_eq!(url.host_str(), Some("idp.example"));
        assert_eq!(
            url.path(),
            "//another.example/.well-known/openid-configuration"
        );
    }

    #[test]
    fn authorization_url_carries_every_parameter_encoded_once() {
        let scopes = [
            "openid".to_owned(),
            "email".to_owned(),
            "profile".to_owned(),
        ];
        let request = AuthorizeRequest {
            authorization_endpoint: "https://idp.example/authorize?prompt=consent",
            client_id: "client id/with+chars",
            redirect_uri: "https://neha.example/api/host/oauth/corp/callback",
            scopes: &scopes,
            state: "state-value",
            nonce: Some(NONCE),
            code_challenge: "challenge-value",
        };

        let url = authorize_url(&request, &egress()).expect("an authorization URL");
        assert!(
            url.starts_with("https://idp.example/authorize?prompt=consent&"),
            "{url}"
        );
        assert!(
            url.contains(
                "redirect_uri=https%3A%2F%2Fneha.example%2Fapi%2Fhost%2Foauth%2Fcorp%2Fcallback"
            ),
            "{url}"
        );
        assert!(url.contains("scope=openid+email+profile"), "{url}");
        assert!(url.contains("client_id=client+id%2Fwith%2Bchars"), "{url}");

        let parsed = reqwest::Url::parse(&url).expect("a URL");
        let parameters: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(
            parameters.get("response_type").map(String::as_str),
            Some("code")
        );
        assert_eq!(
            parameters.get("client_id").map(String::as_str),
            Some("client id/with+chars")
        );
        assert_eq!(
            parameters.get("redirect_uri").map(String::as_str),
            Some("https://neha.example/api/host/oauth/corp/callback")
        );
        assert_eq!(
            parameters.get("scope").map(String::as_str),
            Some("openid email profile")
        );
        assert_eq!(
            parameters.get("state").map(String::as_str),
            Some("state-value")
        );
        assert_eq!(
            parameters.get("code_challenge").map(String::as_str),
            Some("challenge-value")
        );
        assert_eq!(
            parameters.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(parameters.get("nonce").map(String::as_str), Some(NONCE));
        assert_eq!(
            parameters.get("prompt").map(String::as_str),
            Some("consent")
        );

        let bare = AuthorizeRequest {
            scopes: &[],
            nonce: None,
            ..request
        };
        let url = authorize_url(&bare, &egress()).expect("an authorization URL");
        assert!(!url.contains("nonce="), "{url}");
        assert!(!url.contains("scope="), "{url}");
    }

    #[tokio::test]
    async fn a_configured_proxy_carries_every_request() {
        let configured = FakeProxy::start().await;
        let policy = SecurityPolicy {
            outbound_proxy: Some(configured.base.as_str().into()),
            ..hosted_egress()
        };
        let client = build_client(&policy).expect("a client with the deployment's proxy");
        // The target resolves nowhere: only the deployment's proxy can answer,
        // and a client whose proxy this build dropped would fail to connect.
        let answer: Value = client
            .get("http://idp.example.test/jwks")
            .send()
            .await
            .expect("a request through the deployment's proxy")
            .json()
            .await
            .expect("the proxy's answer");

        assert_eq!(answer["via"], json!("proxy"));
        assert_eq!(configured.requests(), ["http://idp.example.test/jwks"]);
    }

    #[test]
    fn a_client_the_environment_could_route_through_a_proxy_is_never_built() {
        // `no_proxy()` runs before anything is added to the builder, so the
        // environment's proxy slot is closed whatever `HTTP_PROXY`,
        // `HTTPS_PROXY`, or `NO_PROXY` says: a client built without a
        // deployment proxy describes none at all. A build that let reqwest
        // install the system proxy describes one here, in any environment.
        let direct = build_client(&egress()).expect("a client without a proxy");
        let described = format!("{direct:?}");
        assert!(!described.contains("proxies"), "{described}");

        // With a deployment proxy the client describes exactly that one, added
        // after the environment's slot was cleared.
        let policy = SecurityPolicy {
            outbound_proxy: Some("http://127.0.0.1:3128".into()),
            ..hosted_egress()
        };
        let proxied = build_client(&policy).expect("a client with a proxy");
        let described = format!("{proxied:?}");
        assert_eq!(described.matches("Matcher").count(), 1, "{described}");
        assert!(described.contains("127.0.0.1:3128"), "{described}");
    }

    #[test]
    fn pkce_pair_derives_the_s256_challenge() {
        let (verifier, challenge) = pkce_pair();
        assert_eq!(verifier.len(), 43);
        assert!(
            verifier
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
            "{verifier}"
        );
        assert_eq!(
            challenge,
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
        );

        let (another, _) = pkce_pair();
        assert_ne!(verifier, another);
        assert_eq!(random_token().len(), 43);
    }

    #[tokio::test]
    async fn rs256_identity_token_proves_the_identity() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));

        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&idp.issuer(), now),
            None,
            &egress(),
        )
        .await
        .expect("a verified identity");
        assert_eq!(
            identity,
            Identity {
                subject: "subject-1".to_owned(),
                email: Some("person@example.com".to_owned()),
                email_verified: Some(true),
                name: Some("Person Example".to_owned()),
                username: None,
            }
        );
        assert_eq!(idp.jwks_fetches(), 1);
    }

    #[tokio::test]
    async fn key_rotation_accepts_es256_and_keeps_published_keys_in_use() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let jwks = JwksCache::new();
        let endpoints = idp.endpoints_without_userinfo();
        let issuer = idp.issuer();
        let rules = rules(&issuer, now);
        let rsa_token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));
        super::verify_id_token(
            &client,
            &jwks,
            &endpoints,
            &rsa_token,
            &rules,
            None,
            &egress(),
        )
        .await
        .expect("an RS256 identity");
        assert_eq!(idp.jwks_fetches(), 1);

        // The provider rotates: an ES256 key joins the published set.
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone(), ec_key().jwk.clone()] }));
        let ec_token = id_token(ec_key(), Algorithm::ES256, &claims(&idp.issuer(), now));
        super::verify_id_token(
            &client,
            &jwks,
            &endpoints,
            &ec_token,
            &rules,
            None,
            &egress(),
        )
        .await
        .expect("an ES256 identity after rotation");
        assert_eq!(idp.jwks_fetches(), 2, "the unknown key id refreshes once");

        // The refreshed set still publishes the key an older token names.
        super::verify_id_token(
            &client,
            &jwks,
            &endpoints,
            &rsa_token,
            &rules,
            None,
            &egress(),
        )
        .await
        .expect("an RS256 identity from the rotated set");
        assert_eq!(idp.jwks_fetches(), 2);
    }

    #[tokio::test]
    async fn distinct_jwks_caches_are_isolated_and_bounded_with_ttl_eviction() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let endpoints = idp.endpoints_without_userinfo();
        let issuer = idp.issuer();
        let rules = rules(&issuer, now);
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&issuer, now));

        let cache_a = JwksCache::new();
        let cache_b = JwksCache::new();
        super::verify_id_token(
            &client,
            &cache_a,
            &endpoints,
            &token,
            &rules,
            None,
            &egress(),
        )
        .await
        .expect("cache A verifies");
        assert_eq!(idp.jwks_fetches(), 1);
        // Cache B belongs to a separate Control Plane and must not reuse cache A.
        super::verify_id_token(
            &client,
            &cache_b,
            &endpoints,
            &token,
            &rules,
            None,
            &egress(),
        )
        .await
        .expect("cache B verifies independently");
        assert_eq!(idp.jwks_fetches(), 2);

        // Bounded capacity evicts the oldest entry and stale TTL expires entries.
        let bounded = JwksCache::with_limits(2, Duration::from_secs(60));
        let base = Instant::now();
        let sample: Vec<Jwk> = vec![serde_json::from_value(rsa_key().jwk.clone()).unwrap()];
        bounded
            .insert("https://a.example/jwks".to_owned(), sample.clone(), base)
            .await;
        bounded
            .insert(
                "https://b.example/jwks".to_owned(),
                sample.clone(),
                base + Duration::from_secs(10),
            )
            .await;
        bounded
            .insert(
                "https://c.example/jwks".to_owned(),
                sample,
                base + Duration::from_secs(20),
            )
            .await;
        assert!(
            bounded
                .get("https://a.example/jwks", base + Duration::from_secs(25))
                .await
                .is_none()
        );
        assert!(
            bounded
                .get("https://b.example/jwks", base + Duration::from_secs(25))
                .await
                .is_some()
        );
        assert!(
            bounded
                .get("https://c.example/jwks", base + Duration::from_secs(25))
                .await
                .is_some()
        );
        // After TTL elapses, remaining entries expire on read.
        assert!(
            bounded
                .get("https://b.example/jwks", base + Duration::from_secs(75))
                .await
                .is_none()
        );
        assert!(
            bounded
                .get("https://c.example/jwks", base + Duration::from_secs(85))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn expired_identity_tokens_get_the_clock_skew_boundary() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let endpoints = idp.endpoints_without_userinfo();
        let issuer = idp.issuer();
        let rules = rules(&issuer, now);

        let mut expired = claims(&idp.issuer(), now);
        expired["exp"] = json!(now - 61);
        let token = id_token(rsa_key(), Algorithm::RS256, &expired);
        let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
            .await
            .expect_err("a token 61 seconds past expiry");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let mut at_boundary = claims(&idp.issuer(), now);
        at_boundary["exp"] = json!(now - 60);
        let token = id_token(rsa_key(), Algorithm::RS256, &at_boundary);
        verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
            .await
            .expect("a token exactly at the skew boundary");

        let mut within = claims(&idp.issuer(), now);
        within["exp"] = json!(now - 59);
        let token = id_token(rsa_key(), Algorithm::RS256, &within);
        verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
            .await
            .expect("a token 59 seconds past expiry");
    }

    #[tokio::test]
    async fn identity_token_claims_are_checked() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let endpoints = idp.endpoints_without_userinfo();
        let issuer = idp.issuer();
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&issuer, now));

        let mut wrong = rules(&issuer, now);
        wrong.nonce = Some("another-nonce");
        let error = verify_id_token(&client, &endpoints, &token, &wrong, None, &egress())
            .await
            .expect_err("a token with another nonce");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let mut missing_nonce = claims(&issuer, now);
        missing_nonce
            .as_object_mut()
            .expect("claims")
            .remove("nonce");
        let token_without_nonce = id_token(rsa_key(), Algorithm::RS256, &missing_nonce);
        let error = verify_id_token(
            &client,
            &endpoints,
            &token_without_nonce,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect_err("a token without the expected nonce");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let mut wrong = rules(&issuer, now);
        wrong.expected_issuer = "https://another.example";
        let error = verify_id_token(&client, &endpoints, &token, &wrong, None, &egress())
            .await
            .expect_err("a token from another issuer");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let mut wrong = rules(&issuer, now);
        wrong.audience = "another-client";
        let error = verify_id_token(&client, &endpoints, &token, &wrong, None, &egress())
            .await
            .expect_err("a token for another client");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let mut early = claims(&issuer, now);
        early["nbf"] = json!(now + 61);
        let early_token = id_token(rsa_key(), Algorithm::RS256, &early);
        let error = verify_id_token(
            &client,
            &endpoints,
            &early_token,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect_err("a token that is not valid yet");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let mut soon = claims(&issuer, now);
        soon["nbf"] = json!(now + 59);
        let soon_token = id_token(rsa_key(), Algorithm::RS256, &soon);
        verify_id_token(
            &client,
            &endpoints,
            &soon_token,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect("a token within the skew boundary");

        // Several audiences need an authorized party that names this client.
        let mut shared = claims(&issuer, now);
        shared["aud"] = json!([AUDIENCE, "another-client"]);
        let shared_token = id_token(rsa_key(), Algorithm::RS256, &shared);
        let error = verify_id_token(
            &client,
            &endpoints,
            &shared_token,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect_err("a multi-audience token without azp");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        shared["azp"] = json!(AUDIENCE);
        let shared_token = id_token(rsa_key(), Algorithm::RS256, &shared);
        verify_id_token(
            &client,
            &endpoints,
            &shared_token,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect("a multi-audience token naming this client as azp");
    }

    #[tokio::test]
    async fn an_authorized_party_always_names_this_client() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let issuer = idp.issuer();

        // One audience, and an authorized party naming another client: the
        // token another client's authorization produced must not sign in here
        // (OpenID Connect Core §3.1.3.7 rule 5).
        let mut claims = claims(&issuer, now);
        claims["azp"] = json!("another-client");
        let token = id_token(rsa_key(), Algorithm::RS256, &claims);
        let error = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect_err("a single-audience token naming another authorized party");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        claims["azp"] = json!(AUDIENCE);
        let token = id_token(rsa_key(), Algorithm::RS256, &claims);
        verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect("a token whose authorized party names this client");
    }

    #[tokio::test]
    async fn unsigned_and_symmetric_identity_tokens_are_refused() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let endpoints = idp.endpoints_without_userinfo();
        let issuer = idp.issuer();
        let rules = rules(&issuer, now);

        let token = unsigned_token(&claims(&idp.issuer(), now));
        let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
            .await
            .expect_err("an alg: none token");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let token = hmac_token(&claims(&idp.issuer(), now));
        let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
            .await
            .expect_err("an HS256 token");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

        let mut header = JwtHeader::new(Algorithm::RS256);
        header.kid = None;
        let token = encode(&header, &claims(&idp.issuer(), now), &rsa_key().encoding)
            .expect("a token naming no key");
        let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
            .await
            .expect_err("a token naming no key");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
        assert_eq!(
            idp.jwks_fetches(),
            0,
            "a refused algorithm never reaches the key set"
        );
    }

    #[tokio::test]
    async fn an_unknown_key_id_refreshes_the_key_set_once() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let mut header = JwtHeader::new(Algorithm::RS256);
        header.kid = Some("unknown-1".to_owned());
        let token = encode(&header, &claims(&idp.issuer(), now), &rsa_key().encoding)
            .expect("a token with an unknown key id");

        let error = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&idp.issuer(), now),
            None,
            &egress(),
        )
        .await
        .expect_err("a token signed by an unpublished key id");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
        assert_eq!(
            idp.jwks_fetches(),
            2,
            "one first fetch and exactly one forced refresh"
        );
    }

    #[tokio::test]
    async fn an_oversized_answer_is_refused() {
        let idp = FakeIdp::start().await;
        // Well over the cap; a reader that ignored the cap would parse it as a
        // valid key set and accept the token.
        idp.set_jwks(json!({
            "keys": [rsa_key().jwk.clone()],
            "padding": "x".repeat(300_000),
        }));
        let now = 1_800_000_000;
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));

        let error = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&idp.issuer(), now),
            None,
            &egress(),
        )
        .await
        .expect_err("an oversized signing key answer");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    }

    #[tokio::test]
    async fn a_signing_key_set_may_carry_certificate_chains() {
        let idp = FakeIdp::start().await;
        // An Entra ID key rotation publishes an `x5c` chain beside each key, so
        // a set well past the answer cap still has to verify.
        let mut jwk = rsa_key().jwk.clone();
        jwk["x5c"] = json!(["A".repeat(120_000)]);
        idp.set_jwks(json!({ "keys": [jwk] }));
        let now = 1_800_000_000;
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));

        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&idp.issuer(), now),
            None,
            &egress(),
        )
        .await
        .expect("an identity from a key set carrying certificate chains");
        assert_eq!(identity.email_verified, Some(true));
    }

    #[tokio::test]
    async fn an_encryption_key_sharing_a_kid_does_not_hide_the_signing_key() {
        // RFC 7517 §4.5: one `kid` may name several keys that differ in `use`
        // or `alg`, and an encryption key may be published first.
        let mut encryption = rsa_key().jwk.clone();
        encryption["use"] = json!("enc");
        encryption["alg"] = json!("RSA-OAEP");
        let mut another_algorithm = rsa_key().jwk.clone();
        another_algorithm["alg"] = json!("RS384");

        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [
            encryption.clone(),
            another_algorithm,
            rsa_key().jwk.clone(),
        ] }));
        let now = 1_800_000_000;
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));
        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&idp.issuer(), now),
            None,
            &egress(),
        )
        .await
        .expect("an identity from the signing key behind the encryption key");
        assert_eq!(identity.email_verified, Some(true));

        // A key set whose only key under that `kid` is for encryption is
        // refused, and a published key set is not refreshed for it.
        let refused = FakeIdp::start().await;
        refused.set_jwks(json!({ "keys": [encryption] }));
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&refused.issuer(), now));
        let error = verify_id_token(
            &client(),
            &refused.endpoints_without_userinfo(),
            &token,
            &rules(&refused.issuer(), now),
            None,
            &egress(),
        )
        .await
        .expect_err("a signing key published for encryption only");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
        assert_eq!(refused.jwks_fetches(), 1);
    }

    #[tokio::test]
    async fn userinfo_completes_an_identity_the_token_leaves_incomplete() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let endpoints = idp.endpoints();
        let issuer = idp.issuer();
        let rules = rules(&issuer, now);

        // A token with an email needs no UserInfo request.
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));
        let identity = verify_id_token(
            &client,
            &endpoints,
            &token,
            &rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect("an identity from the token alone");
        assert_eq!(identity.email.as_deref(), Some("person@example.com"));
        assert_eq!(idp.requests_to("/userinfo").len(), 0);

        // A token without an email, name, or verification asks UserInfo.
        let mut bare = claims(&idp.issuer(), now);
        for claim in ["email", "email_verified", "name"] {
            bare.as_object_mut().expect("claims").remove(claim);
        }
        idp.set_userinfo(json!({
            "sub": "subject-1",
            "email": "verified@example.com",
            "email_verified": "true",
            "name": "User Info Name",
        }));
        let token = id_token(rsa_key(), Algorithm::RS256, &bare);
        let identity = verify_id_token(
            &client,
            &endpoints,
            &token,
            &rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect("an identity completed by UserInfo");
        assert_eq!(
            identity,
            Identity {
                subject: "subject-1".to_owned(),
                email: Some("verified@example.com".to_owned()),
                email_verified: Some(true),
                name: Some("User Info Name".to_owned()),
                username: None,
            }
        );
        let requests = idp.requests_to("/userinfo");
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].authorization.as_deref(),
            Some("Bearer the-access-token")
        );
        assert_eq!(requests[0].accept.as_deref(), Some("application/json"));

        // A UserInfo answer for another subject is refused.
        idp.set_userinfo(json!({
            "sub": "another-subject",
            "email": "another@example.com",
            "email_verified": true,
        }));
        let token = id_token(rsa_key(), Algorithm::RS256, &bare);
        let error = verify_id_token(
            &client,
            &endpoints,
            &token,
            &rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect_err("a UserInfo answer for another subject");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    }

    #[tokio::test]
    async fn userinfo_without_required_email_degrades_errors_but_still_refuses_subject_mismatch() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let endpoints = idp.endpoints();
        let issuer = idp.issuer();
        let mut optional_email_rules = rules(&issuer, now);
        optional_email_rules.require_email = false;

        // Blank email in id_token + failing /userinfo degrades cleanly to the
        // verified id_token identity when require_email is false.
        let mut blank_email = claims(&issuer, now);
        blank_email["email"] = json!("   ");
        blank_email
            .as_object_mut()
            .expect("claims")
            .remove("email_verified");
        blank_email["preferred_username"] = json!("octocat");
        idp.set_userinfo_status(500);
        let token = id_token(rsa_key(), Algorithm::RS256, &blank_email);
        let identity = verify_id_token(
            &client,
            &endpoints,
            &token,
            &optional_email_rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect("a failing /userinfo degrades cleanly when email is not required");
        assert_eq!(identity.subject, "subject-1");
        assert_eq!(identity.email, None);
        assert_eq!(identity.name.as_deref(), Some("Person Example"));
        assert_eq!(identity.username.as_deref(), Some("octocat"));

        // The same failure is still propagated when require_email is true.
        let strict_rules = rules(&issuer, now);
        let strict_error = verify_id_token(
            &client,
            &endpoints,
            &token,
            &strict_rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect_err("a failing /userinfo must still fail when email is required");
        assert!(
            matches!(strict_error, ProtocolError::Unreachable),
            "{strict_error:?}"
        );

        // Blank email returned by /userinfo is also normalized to None.
        idp.set_userinfo_status(200);
        idp.set_userinfo(json!({
            "sub": "subject-1",
            "email": "",
            "name": "User Info Name",
        }));
        let identity = verify_id_token(
            &client,
            &endpoints,
            &token,
            &optional_email_rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect("blank email from /userinfo normalizes to None");
        assert_eq!(identity.email, None);

        // Subject mismatch from /userinfo is ALWAYS refused, even when require_email is false.
        idp.set_userinfo(json!({
            "sub": "another-subject",
            "email": "attacker@example.com",
            "email_verified": true,
        }));
        let mismatch = verify_id_token(
            &client,
            &endpoints,
            &token,
            &optional_email_rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect_err("a subject mismatch must still be refused when email is not required");
        assert!(
            matches!(&mismatch, ProtocolError::Refused(_)),
            "{mismatch:?}"
        );
    }

    #[tokio::test]
    async fn userinfo_proves_the_address_the_token_leaves_unverified() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let client = client();
        let endpoints = idp.endpoints();
        let issuer = idp.issuer();
        let rules = rules(&issuer, now);

        // The token names an address but carries no `email_verified` claim.
        let mut unverified = claims(&issuer, now);
        unverified
            .as_object_mut()
            .expect("claims")
            .remove("email_verified");

        // UserInfo naming the same address in another case proves it.
        idp.set_userinfo(json!({
            "sub": "subject-1",
            "email": "Person@Example.com",
            "email_verified": true,
        }));
        let token = id_token(rsa_key(), Algorithm::RS256, &unverified);
        let identity = verify_id_token(
            &client,
            &endpoints,
            &token,
            &rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect("an identity UserInfo verified");
        assert_eq!(identity.email.as_deref(), Some("person@example.com"));
        assert_eq!(identity.email_verified, Some(true));
        assert_eq!(idp.requests_to("/userinfo").len(), 1);

        // UserInfo speaking for another mailbox proves nothing about this one.
        idp.set_userinfo(json!({
            "sub": "subject-1",
            "email": "other@example.com",
            "email_verified": true,
        }));
        let token = id_token(rsa_key(), Algorithm::RS256, &unverified);
        let identity = verify_id_token(
            &client,
            &endpoints,
            &token,
            &rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect("an identity UserInfo does not speak for");
        assert_eq!(identity.email.as_deref(), Some("person@example.com"));
        assert_eq!(identity.email_verified, None);

        // A token that already names the verification needs no request.
        let token = id_token(rsa_key(), Algorithm::RS256, &claims(&issuer, now));
        let identity = verify_id_token(
            &client,
            &endpoints,
            &token,
            &rules,
            Some("the-access-token"),
            &egress(),
        )
        .await
        .expect("an identity the token completed");
        assert_eq!(identity.email_verified, Some(true));
        assert_eq!(idp.requests_to("/userinfo").len(), 2);
    }

    #[tokio::test]
    async fn code_exchange_uses_client_secret_post_and_hides_provider_text() {
        let idp = FakeIdp::start().await;
        let endpoints = idp.endpoints_without_userinfo();
        idp.set_token(json!({
            "id_token": "the-id-token",
            "access_token": "the-access-token",
            "token_type": "Bearer",
        }));

        let tokens = exchange_code(
            &client(),
            &endpoints,
            "client-id",
            "client-secret",
            "https://neha.example/api/host/oauth/corp/callback",
            "the-code",
            "the-verifier",
            &egress(),
        )
        .await
        .expect("exchanged tokens");
        assert_eq!(tokens.id_token.as_deref(), Some("the-id-token"));
        assert_eq!(tokens.access_token.as_deref(), Some("the-access-token"));
        let posted = idp.requests_to("/token").pop().expect("a token request");
        assert_eq!(
            posted.form.grant_type.as_deref(),
            Some("authorization_code")
        );
        assert_eq!(posted.form.client_id.as_deref(), Some("client-id"));
        assert_eq!(posted.form.client_secret.as_deref(), Some("client-secret"));
        assert_eq!(
            posted.form.redirect_uri.as_deref(),
            Some("https://neha.example/api/host/oauth/corp/callback")
        );
        assert_eq!(posted.form.code.as_deref(), Some("the-code"));
        assert_eq!(posted.form.code_verifier.as_deref(), Some("the-verifier"));
        assert_eq!(posted.accept.as_deref(), Some("application/json"));
        assert_eq!(posted.user_agent.as_deref(), Some(USER_AGENT));

        // A refusal is our own message: the provider's text and the code never
        // enter it.
        idp.set_token_status(400);
        idp.set_token_failure("PROVIDER-ECHO-THE-CODE-AND-SECRET");
        let error = exchange_code(
            &client(),
            &endpoints,
            "client-id",
            "client-secret",
            "https://neha.example/callback",
            "the-code",
            "the-verifier",
            &egress(),
        )
        .await
        .expect_err("a refused exchange");
        assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
        let message = error.to_string();
        assert!(
            !message.contains("PROVIDER-ECHO-THE-CODE-AND-SECRET"),
            "{message}"
        );
        assert!(!message.contains("the-code"), "{message}");
        assert!(!message.contains("client-secret"), "{message}");

        // A server error is the provider being unreachable.
        idp.set_token_status(500);
        let error = exchange_code(
            &client(),
            &endpoints,
            "client-id",
            "client-secret",
            "https://neha.example/callback",
            "the-code",
            "the-verifier",
            &egress(),
        )
        .await
        .expect_err("a failing provider");
        assert!(matches!(&error, ProtocolError::Unreachable), "{error:?}");
    }

    #[tokio::test]
    async fn github_sign_in_uses_the_numeric_account_and_verified_primary_email() {
        let idp = FakeIdp::start().await;
        let base = idp.issuer();
        let endpoints = GitHubEndpoints {
            authorize: format!("{base}/login/oauth/authorize"),
            token: format!("{base}/token"),
            user: format!("{base}/user"),
            emails: format!("{base}/user/emails"),
        };
        let scopes = ["read:user".to_owned(), "user:email".to_owned()];
        let request = AuthorizeRequest {
            authorization_endpoint: &base,
            client_id: "gh-client",
            redirect_uri: "https://neha.example/api/host/oauth/github/callback",
            scopes: &scopes,
            state: "gh-state",
            nonce: Some(NONCE),
            code_challenge: "",
        };

        let verifier = "gh-verifier";
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut request = request;
        request.code_challenge = &challenge;
        let url = github_authorize_url(&request, &endpoints, &egress())
            .await
            .expect("a GitHub authorization URL");
        let parsed = reqwest::Url::parse(&url).expect("a URL");
        let parameters: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(
            parameters.get("response_type").map(String::as_str),
            Some("code")
        );
        assert_eq!(
            parameters.get("client_id").map(String::as_str),
            Some("gh-client")
        );
        assert_eq!(
            parameters.get("redirect_uri").map(String::as_str),
            Some("https://neha.example/api/host/oauth/github/callback")
        );
        assert_eq!(
            parameters.get("scope").map(String::as_str),
            Some("read:user user:email")
        );
        assert_eq!(
            parameters.get("state").map(String::as_str),
            Some("gh-state")
        );
        // GitHub speaks OAuth 2.0, not OIDC: no nonce. PKCE parameters are
        // sent because a server may adopt them, and they bind nothing that is
        // not also bound by the client secret.
        assert!(!parameters.contains_key("nonce"));
        assert_eq!(
            parameters.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            parameters.get("code_challenge").map(String::as_str),
            Some(challenge.as_str())
        );

        idp.set_token(json!({
            "access_token": "gh-access-token",
            "token_type": "bearer",
            "scope": "read:user,user:email",
        }));
        let token = github_exchange_code(
            &client(),
            &endpoints,
            "gh-client",
            "gh-secret",
            "https://neha.example/api/host/oauth/github/callback",
            "gh-code",
            verifier,
            &egress(),
        )
        .await
        .expect("a GitHub access token");
        assert_eq!(token, "gh-access-token");
        let exchange = idp.requests_to("/token").pop().expect("a token request");
        assert_eq!(exchange.form.client_id.as_deref(), Some("gh-client"));
        assert_eq!(exchange.form.client_secret.as_deref(), Some("gh-secret"));
        assert_eq!(exchange.form.code.as_deref(), Some("gh-code"));
        assert_eq!(exchange.form.code_verifier.as_deref(), Some(verifier));
        assert_eq!(exchange.accept.as_deref(), Some("application/json"));

        // An id the provider cannot mean is refused rather than becoming a
        // subject every malformed answer shares.
        for id in [0_i64, -1] {
            idp.set_github_user(json!({ "id": id, "login": "octocat" }));
            assert!(
                github_user(&client(), &endpoints, &token, &egress())
                    .await
                    .is_err(),
                "id {id}"
            );
        }
        idp.set_github_user(json!({
            "id": 42,
            "login": "octocat",
            "name": "The Octocat",
        }));
        let user = github_user(&client(), &endpoints, &token, &egress())
            .await
            .expect("a GitHub profile");
        assert_eq!(
            user,
            GitHubUser {
                subject: "42".to_owned(),
                login: "octocat".to_owned(),
                name: Some("The Octocat".to_owned()),
            }
        );

        // A boolean verified flag and the string spelling both count.
        idp.set_github_emails(json!([
            { "email": "hidden@example.com", "primary": true, "verified": false },
            { "email": "other@example.com", "primary": false, "verified": true },
            { "email": "bool@example.com", "primary": true, "verified": true },
        ]));
        assert_eq!(
            github_primary_verified_email(&client(), &endpoints, &token, &egress())
                .await
                .expect("a verified primary email")
                .as_deref(),
            Some("bool@example.com")
        );
        idp.set_github_emails(json!([
            { "email": "verified@example.com", "primary": true, "verified": "true" },
        ]));
        assert_eq!(
            github_primary_verified_email(&client(), &endpoints, &token, &egress())
                .await
                .expect("a text-spelled verified primary email")
                .as_deref(),
            Some("verified@example.com")
        );

        // No verified primary address means no usable email.
        idp.set_github_emails(json!([
            { "email": "hidden@example.com", "primary": true, "verified": false },
            { "email": "other@example.com", "primary": false, "verified": true },
        ]));
        assert_eq!(
            github_primary_verified_email(&client(), &endpoints, &token, &egress())
                .await
                .expect("no verified primary email"),
            None
        );

        for request in idp
            .requests_to("/user")
            .into_iter()
            .chain(idp.requests_to("/user/emails"))
        {
            assert_eq!(
                request.accept.as_deref(),
                Some("application/vnd.github+json")
            );
            assert_eq!(
                request.authorization.as_deref(),
                Some("Bearer gh-access-token")
            );
            assert_eq!(request.user_agent.as_deref(), Some(USER_AGENT));
        }
    }

    /// One tenant GUID a test uses as a work or school tenant.
    const ORGANIZATION_TENANT_ID: &str = "72f988bf-86f1-41af-91ab-2d7cd011db47";

    /// One Microsoft issuer naming one tenant.
    fn microsoft_issuer(tenant: &str) -> String {
        format!("https://login.microsoftonline.com/{tenant}/v2.0")
    }

    #[test]
    fn microsoft_issuers_follow_the_configured_tenant_mode() {
        // A single tenant matches its own GUID in either case, and nothing else.
        let single_issuer = microsoft_issuer(ORGANIZATION_TENANT_ID);
        let single = microsoft_rules(&single_issuer, MicrosoftTenantMode::Single, 0);
        assert!(issuer_allowed(
            &microsoft_issuer(&ORGANIZATION_TENANT_ID.to_ascii_uppercase()),
            &single
        ));
        assert!(microsoft_tenant_allowed(
            Some(&ORGANIZATION_TENANT_ID.to_ascii_uppercase()),
            &single_issuer,
            MicrosoftTenantMode::Single
        ));
        assert!(!issuer_allowed(
            &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
            &single
        ));
        assert!(!issuer_allowed(&microsoft_issuer("common"), &single));
        // The published template stands for a tenant during discovery only: a
        // signed token never names one.
        assert!(!issuer_allowed(
            "https://login.microsoftonline.com/{tenantid}/v2.0",
            &single
        ));

        // `common` signs in any tenant, but never the literal sentinel, and the
        // signed tenant is what binds `iss` to `tid`.
        let common_issuer = microsoft_issuer("common");
        let common = microsoft_rules(&common_issuer, MicrosoftTenantMode::Common, 0);
        assert!(issuer_allowed(&single_issuer, &common));
        assert!(!issuer_allowed(&common_issuer, &common));
        assert!(microsoft_tenant_allowed(
            Some(ORGANIZATION_TENANT_ID),
            &single_issuer,
            MicrosoftTenantMode::Common
        ));
        assert!(!microsoft_tenant_allowed(
            Some(MICROSOFT_CONSUMER_TENANT_ID),
            &single_issuer,
            MicrosoftTenantMode::Common
        ));

        // `organizations` takes a work account and refuses a personal one.
        let organizations_issuer = microsoft_issuer("organizations");
        let organizations =
            microsoft_rules(&organizations_issuer, MicrosoftTenantMode::Organizations, 0);
        assert!(issuer_allowed(&single_issuer, &organizations));
        assert!(!issuer_allowed(
            &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
            &organizations
        ));
        assert!(!microsoft_tenant_allowed(
            Some(MICROSOFT_CONSUMER_TENANT_ID),
            &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
            MicrosoftTenantMode::Organizations
        ));

        // `consumers` takes a personal account and refuses a work one.
        let consumers_issuer = microsoft_issuer("consumers");
        let consumers = microsoft_rules(&consumers_issuer, MicrosoftTenantMode::Consumers, 0);
        assert!(issuer_allowed(
            &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
            &consumers
        ));
        assert!(!issuer_allowed(&single_issuer, &consumers));
        assert!(!microsoft_tenant_allowed(
            Some(ORGANIZATION_TENANT_ID),
            &single_issuer,
            MicrosoftTenantMode::Consumers
        ));
        assert!(microsoft_tenant_allowed(
            Some(MICROSOFT_CONSUMER_TENANT_ID),
            &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
            MicrosoftTenantMode::Consumers
        ));
    }

    #[test]
    fn a_microsoft_issuer_is_exactly_the_v2_login_host_and_a_tenant_guid() {
        assert_eq!(
            microsoft_issuer_tenant(&microsoft_issuer(ORGANIZATION_TENANT_ID)).as_deref(),
            Some(ORGANIZATION_TENANT_ID)
        );
        assert_eq!(
            microsoft_issuer_tenant(&microsoft_issuer(
                &ORGANIZATION_TENANT_ID.to_ascii_uppercase()
            ))
            .as_deref(),
            Some(ORGANIZATION_TENANT_ID)
        );
        for refused in [
            format!("http://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0"),
            format!("https://login.microsoftonline.com:8443/{ORGANIZATION_TENANT_ID}/v2.0"),
            format!("https://user:secret@login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0"),
            format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0?x=1"),
            format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0#x"),
            format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v1.0"),
            format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}"),
            format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0/extra"),
            format!("https://login.example.com/{ORGANIZATION_TENANT_ID}/v2.0"),
            "https://login.microsoftonline.com/common/v2.0".to_owned(),
            "https://login.microsoftonline.com/{tenantid}/v2.0".to_owned(),
            "https://login.microsoftonline.com/{tenantid}/v2.0/".to_owned(),
        ] {
            assert!(microsoft_issuer_tenant(&refused).is_none(), "{refused}");
        }
    }

    #[tokio::test]
    async fn a_microsoft_personal_account_is_verified_without_the_claim() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let expected = microsoft_issuer("common");
        // Microsoft verifies a personal account's address at sign-up and never
        // publishes `email_verified` for it.
        let claims = microsoft_claims(MICROSOFT_CONSUMER_TENANT_ID, now);
        assert!(claims.get("email_verified").is_none());
        let token = id_token(rsa_key(), Algorithm::RS256, &claims);

        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &microsoft_rules(&expected, MicrosoftTenantMode::Common, now),
            None,
            &egress(),
        )
        .await
        .expect("a personal Microsoft account");
        assert_eq!(
            identity,
            Identity {
                subject: "subject-1".to_owned(),
                email: Some("person@example.com".to_owned()),
                email_verified: Some(true),
                name: Some("Person Example".to_owned()),
                username: None,
            }
        );
    }

    #[tokio::test]
    async fn a_microsoft_organization_proves_the_domain_owner_verified() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let expected = microsoft_issuer("common");
        let issuer = idp.issuer();
        let rules = microsoft_rules(&expected, MicrosoftTenantMode::Common, now);

        // Microsoft publishes the optional claim as `1`/`0` or as text; every
        // spelling that says the domain is verified proves the address.
        for (spelling, verified) in [
            (json!(1), Some(true)),
            (json!(0), Some(false)),
            (json!(true), Some(true)),
            (json!("1"), Some(true)),
            (json!("true"), Some(true)),
            (json!("0"), Some(false)),
            (json!("false"), Some(false)),
        ] {
            let mut claims = microsoft_claims(ORGANIZATION_TENANT_ID, now);
            claims["xms_edov"] = spelling.clone();
            let token = id_token(rsa_key(), Algorithm::RS256, &claims);
            let identity = verify_id_token(
                &client(),
                &idp.endpoints_without_userinfo(),
                &token,
                &rules,
                None,
                &egress(),
            )
            .await
            .unwrap_or_else(|error| panic!("{spelling}: {error:?} {issuer}"));
            assert_eq!(identity.email_verified, verified, "{spelling}");
        }
    }

    #[tokio::test]
    async fn a_microsoft_organization_that_proves_nothing_stays_unverified() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let expected = microsoft_issuer("common");
        let rules = microsoft_rules(&expected, MicrosoftTenantMode::Common, now);
        let claims = microsoft_claims(ORGANIZATION_TENANT_ID, now);
        let token = id_token(rsa_key(), Algorithm::RS256, &claims);

        // Any tenant may assert any address, so a multi-tenant work account
        // proves nothing without its own verification.
        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules,
            None,
            &egress(),
        )
        .await
        .expect("an unverified multi-tenant work account");
        assert_eq!(identity.email_verified, Some(false));

        // A token that names no address is not verified either, whatever its
        // tenant.
        let mut bare = microsoft_claims(MICROSOFT_CONSUMER_TENANT_ID, now);
        bare.as_object_mut().expect("claims").remove("email");
        let token = id_token(rsa_key(), Algorithm::RS256, &bare);
        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules,
            None,
            &egress(),
        )
        .await
        .expect("a personal account with no address");
        assert_eq!(identity.email_verified, Some(false));
    }

    #[tokio::test]
    async fn the_microsoft_address_rule_does_not_apply_to_another_provider() {
        let idp = FakeIdp::start().await;
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
        let now = 1_800_000_000;
        let issuer = idp.issuer();
        let mut claims = claims(&issuer, now);
        claims
            .as_object_mut()
            .expect("claims")
            .remove("email_verified");
        claims["tid"] = json!(MICROSOFT_CONSUMER_TENANT_ID);
        claims["xms_edov"] = json!(1);
        let token = id_token(rsa_key(), Algorithm::RS256, &claims);

        // The same claims prove nothing to a standard OpenID Connect provider:
        // only a Microsoft sign-in reads them.
        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules(&issuer, now),
            None,
            &egress(),
        )
        .await
        .expect("a standard provider's identity");
        assert_eq!(identity.email_verified, None);
    }

    #[test]
    fn every_boolean_spelling_a_provider_publishes_is_read() {
        for (value, expected) in [
            (json!(true), Some(true)),
            (json!(false), Some(false)),
            (json!(1), Some(true)),
            (json!(0), Some(false)),
            (json!("1"), Some(true)),
            (json!("true"), Some(true)),
            (json!("TRUE"), Some(true)),
            (json!("0"), Some(false)),
            (json!("false"), Some(false)),
            (json!("yes"), None),
            (json!(2), None),
            (Value::Null, None),
        ] {
            let claims: IdClaims = serde_json::from_value(json!({
                "sub": "subject-1",
                "iss": "https://idp.example",
                "aud": AUDIENCE,
                "exp": 1_800_000_300_i64,
                "email": "person@example.com",
                "email_verified": value.clone(),
                "xms_edov": value.clone(),
            }))
            .expect("claims");
            assert_eq!(claims.email_verified, expected, "{value}");
            assert_eq!(claims.xms_edov, expected, "{value}");
        }
    }

    #[test]
    fn a_debug_line_never_carries_a_token_the_subject_or_an_address() {
        const ID_TOKEN: &str = "SECRET-ID-TOKEN";
        const ACCESS_TOKEN: &str = "SECRET-ACCESS-TOKEN";
        const SUBJECT: &str = "subject-sentinel";
        const EMAIL: &str = "secret@example.com";
        const NONCE: &str = "nonce-sentinel";
        const NAME: &str = "Name Sentinel";

        let tokens = TokenSet {
            id_token: Some(ID_TOKEN.to_owned()),
            access_token: Some(ACCESS_TOKEN.to_owned()),
        };
        let identity = Identity {
            subject: SUBJECT.to_owned(),
            email: Some(EMAIL.to_owned()),
            email_verified: Some(true),
            name: Some(NAME.to_owned()),
            username: None,
        };
        let claims: IdClaims = serde_json::from_value(json!({
            "iss": "https://login.microsoftonline.com/common/v2.0",
            "aud": AUDIENCE,
            "sub": SUBJECT,
            "exp": 1_800_000_300_i64,
            "nonce": NONCE,
            "email": EMAIL,
            "email_verified": true,
            "name": NAME,
            "xms_edov": 1,
        }))
        .expect("claims");
        let userinfo: UserInfoClaims = serde_json::from_value(json!({
            "sub": SUBJECT,
            "email": EMAIL,
            "email_verified": true,
            "name": NAME,
        }))
        .expect("user information claims");

        for described in [
            format!("{tokens:?}"),
            format!("{identity:?}"),
            format!("{claims:?}"),
            format!("{userinfo:?}"),
        ] {
            assert!(described.contains("<redacted>"), "{described}");
            for sentinel in [ID_TOKEN, ACCESS_TOKEN, SUBJECT, EMAIL, NONCE, NAME] {
                assert!(!described.contains(sentinel), "{sentinel}: {described}");
            }
        }

        // What a refused sign-in turns on stays readable: the verification
        // outcome, and the issuer the token's tenant rules are checked against.
        assert!(
            format!("{identity:?}").contains("Some(true)"),
            "{identity:?}"
        );
        assert!(format!("{claims:?}").contains("common"), "{claims:?}");
    }
}

#[cfg(test)]
mod entra_proptests {
    use proptest::prelude::*;
    use proptest::test_runner::RngSeed;

    use super::{
        MICROSOFT_CONSUMER_TENANT_ID, MicrosoftTenantMode, email_verified,
        microsoft_issuer_allowed, microsoft_issuer_tenant, microsoft_tenant_allowed,
    };

    fn config() -> ProptestConfig {
        ProptestConfig {
            cases: 128,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0x4e65_6861_006b),
            ..ProptestConfig::default()
        }
    }

    fn guid() -> impl Strategy<Value = String> {
        (
            "[0-9a-fA-F]{8}",
            "[0-9a-fA-F]{4}",
            "[0-9a-fA-F]{4}",
            "[0-9a-fA-F]{4}",
            "[0-9a-fA-F]{12}",
        )
            .prop_map(|(a, b, c, d, e)| format!("{a}-{b}-{c}-{d}-{e}"))
    }

    fn tenant_guid_or_consumer() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => guid(),
            1 => prop::bool::ANY.prop_map(|upper| {
                if upper {
                    MICROSOFT_CONSUMER_TENANT_ID.to_ascii_uppercase()
                } else {
                    MICROSOFT_CONSUMER_TENANT_ID.to_owned()
                }
            }),
        ]
    }

    fn tenant_mode() -> impl Strategy<Value = MicrosoftTenantMode> {
        prop_oneof![
            Just(MicrosoftTenantMode::Single),
            Just(MicrosoftTenantMode::Common),
            Just(MicrosoftTenantMode::Organizations),
            Just(MicrosoftTenantMode::Consumers),
        ]
    }

    proptest! {
        #![proptest_config(config())]

        #[test]
        fn microsoft_issuer_tenant_accepts_only_exact_https_guid_v2(
            tid in guid(),
            bad_scheme in prop_oneof![Just("http"), Just("ftp")],
            bad_host in prop_oneof![
                Just("evil.example"),
                Just("login.microsoftonline.com.evil.example"),
                Just("accounts.google.com"),
            ],
            port in 1_u16..=65_535,
            extra in "[a-z0-9]{1,8}",
            sentinel in prop_oneof![
                Just("common"),
                Just("organizations"),
                Just("consumers"),
                Just("{tenantid}"),
            ],
        ) {
            let valid = format!("https://login.microsoftonline.com/{tid}/v2.0");
            prop_assert_eq!(microsoft_issuer_tenant(&valid), Some(tid.to_ascii_lowercase()));

            // Sentinels, non-HTTPS, wrong host, explicit port, query, fragment,
            // userinfo, or extra path segments are never accepted.
            for bad in [
                format!("https://login.microsoftonline.com/{sentinel}/v2.0"),
                format!("{bad_scheme}://login.microsoftonline.com/{tid}/v2.0"),
                format!("https://{bad_host}/{tid}/v2.0"),
                format!("https://login.microsoftonline.com:{port}/{tid}/v2.0"),
                format!("https://login.microsoftonline.com/{tid}/v2.0?{extra}=1"),
                format!("https://login.microsoftonline.com/{tid}/v2.0#{extra}"),
                format!("https://{extra}@login.microsoftonline.com/{tid}/v2.0"),
                format!("https://login.microsoftonline.com/{tid}/v2.0/{extra}"),
                format!("https://login.microsoftonline.com/{tid}/v1.0"),
            ] {
                prop_assert_eq!(
                    microsoft_issuer_tenant(&bad),
                    None,
                    "accepted bad issuer {:?}",
                    bad
                );
            }
        }

        #[test]
        fn microsoft_tenant_binding_enforces_tid_match_and_mode_boundaries(
            tid in tenant_guid_or_consumer(),
            other_tid in tenant_guid_or_consumer(),
            same_as_expected in any::<bool>(),
            mode in tenant_mode(),
        ) {
            let issuer = format!("https://login.microsoftonline.com/{tid}/v2.0");
            let expected_tid = if same_as_expected {
                tid.to_ascii_uppercase()
            } else {
                other_tid.clone()
            };
            let expected = format!("https://login.microsoftonline.com/{expected_tid}/v2.0");
            let lower_tid = tid.to_ascii_lowercase();
            let lower_expected = expected_tid.to_ascii_lowercase();
            let lower_other = other_tid.to_ascii_lowercase();
            let is_consumer = lower_tid == MICROSOFT_CONSUMER_TENANT_ID;

            // Missing or mismatched `tid` is always rejected.
            prop_assert!(!microsoft_tenant_allowed(None, &issuer, mode));
            if lower_tid != lower_other {
                prop_assert!(!microsoft_tenant_allowed(Some(&other_tid), &issuer, mode));
            }

            // Consumer vs Organization vs Single mode separation (including mixed-case match).
            match mode {
                MicrosoftTenantMode::Single => {
                    prop_assert_eq!(
                        microsoft_issuer_allowed(&issuer, &expected, mode),
                        lower_tid == lower_expected
                    );
                    prop_assert!(microsoft_tenant_allowed(Some(&tid), &issuer, mode));
                    prop_assert!(microsoft_tenant_allowed(
                        Some(&tid.to_ascii_uppercase()),
                        &issuer,
                        mode,
                    ));
                }
                MicrosoftTenantMode::Common => {
                    prop_assert!(microsoft_issuer_allowed(&issuer, &expected, mode));
                    prop_assert!(microsoft_tenant_allowed(Some(&tid), &issuer, mode));
                }
                MicrosoftTenantMode::Organizations => {
                    prop_assert_eq!(microsoft_issuer_allowed(&issuer, &expected, mode), !is_consumer);
                    prop_assert_eq!(microsoft_tenant_allowed(Some(&tid), &issuer, mode), !is_consumer);
                }
                MicrosoftTenantMode::Consumers => {
                    prop_assert_eq!(microsoft_issuer_allowed(&issuer, &expected, mode), is_consumer);
                    prop_assert_eq!(microsoft_tenant_allowed(Some(&tid), &issuer, mode), is_consumer);
                }
            }

            // Consumer GUID explicitly checked on both issuer and tenant checks.
            let consumer_issuer = format!(
                "https://login.microsoftonline.com/{MICROSOFT_CONSUMER_TENANT_ID}/v2.0"
            );
            prop_assert!(microsoft_issuer_allowed(
                &consumer_issuer,
                &expected,
                MicrosoftTenantMode::Consumers,
            ));
            prop_assert!(!microsoft_issuer_allowed(
                &consumer_issuer,
                &expected,
                MicrosoftTenantMode::Organizations,
            ));
            prop_assert!(microsoft_tenant_allowed(
                Some(MICROSOFT_CONSUMER_TENANT_ID),
                &consumer_issuer,
                MicrosoftTenantMode::Consumers,
            ));
            prop_assert!(!microsoft_tenant_allowed(
                Some(MICROSOFT_CONSUMER_TENANT_ID),
                &consumer_issuer,
                MicrosoftTenantMode::Organizations,
            ));
        }

        #[test]
        fn microsoft_email_verified_requires_proof_for_org_accounts(
            tid in prop::option::of(tenant_guid_or_consumer()),
            mode in tenant_mode(),
            xms_edov in prop::option::of(any::<bool>()),
            claimed in prop::option::of(any::<bool>()),
            email in prop::option::of(prop_oneof![Just("user@example.com".to_owned()), Just("   ".to_owned())]),
        ) {
            let result = email_verified(
                Some(mode),
                tid.as_deref(),
                xms_edov,
                email.as_deref(),
                claimed,
            );
            let has_email = email.as_deref().is_some_and(|e| !e.trim().is_empty());
            let is_personal = tid
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(MICROSOFT_CONSUMER_TENANT_ID));

            if !has_email {
                prop_assert_eq!(result, Some(false));
            } else if !is_personal && claimed != Some(true) && xms_edov != Some(true) {
                // Multi-tenant org accounts (and tokens missing `tid`) with neither
                // `email_verified: true` nor `xms_edov: true` must never be treated as verified.
                prop_assert_eq!(result, Some(false));
            } else {
                prop_assert_eq!(result, Some(true));
            }

            // Non-Microsoft providers pass `claimed` through verbatim.
            prop_assert_eq!(
                email_verified(None, tid.as_deref(), xms_edov, email.as_deref(), claimed),
                claimed
            );
        }
    }
}
