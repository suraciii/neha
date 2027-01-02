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
mod tests;

#[cfg(test)]
mod entra_proptests;
