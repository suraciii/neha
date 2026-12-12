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
//! algorithm are refused before any claim is trusted. The signing keys are
//! cached per `jwks_uri` for one hour in a process-wide [`OnceLock`] cache, so
//! [`verify_id_token`] keeps one signature for every caller; an unknown `kid`
//! forces exactly one early refresh, which is what lets a provider rotate keys
//! without a restart.

#![allow(dead_code)] // The hosting routes are the only production caller and land beside this module.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::jwk::{
    AlgorithmParameters, EllipticCurve, Jwk, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse,
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use neha_space::net::{EgressResolver, SecurityPolicy, endpoint_is_allowed};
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

/// Builds the one HTTP client every external sign-in request uses.
///
/// A User-Agent is required by GitHub and by several identity providers behind
/// edge proxies. Redirects stay unfollowed so an endpoint cannot hand a code,
/// a secret, or a token to another address, and no proxy resolves the
/// destination outside the deployment's outbound policy.
///
/// `None` means the deployment configured an outbound proxy this build cannot
/// parse: external sign-in then answers its refusal instead of quietly reaching
/// the provider directly.
pub(crate) fn build_client(policy: &SecurityPolicy) -> Option<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    match policy.outbound_proxy.as_deref() {
        // A configured proxy is the operator's outbound boundary: it filters
        // the destination, so this client keeps no resolver of its own.
        Some(proxy) => {
            builder = builder.proxy(reqwest::Proxy::all(proxy).ok()?);
        }
        None => {
            builder = builder.no_proxy();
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
pub(crate) enum ProtocolError {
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
pub(crate) struct OidcEndpoints {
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
/// address under [`Egress`].
pub(crate) async fn discover(
    client: &reqwest::Client,
    issuer: &str,
    egress: &SecurityPolicy,
) -> Result<OidcEndpoints, ProtocolError> {
    let issuer_url = parse_identifier(issuer, "the issuer", egress)?;
    let url = openid_configuration_url(&issuer_url)?;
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
fn openid_configuration_url(issuer: &reqwest::Url) -> Result<reqwest::Url, ProtocolError> {
    let mut base = issuer.clone();
    base.set_query(None);
    base.set_fragment(None);
    let path = base.path().trim_end_matches('/');
    base.join(&format!("{path}/.well-known/openid-configuration"))
        .map_err(|_| refused("the discovery address is not valid"))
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
pub(crate) struct AuthorizeRequest<'a> {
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
pub(crate) fn authorize_url(request: &AuthorizeRequest<'_>) -> Result<String, ProtocolError> {
    authorization_url(request, true)
}

/// Builds one authorization URL, with or without the OIDC nonce.
fn authorization_url(
    request: &AuthorizeRequest<'_>,
    with_nonce: bool,
) -> Result<String, ProtocolError> {
    let mut url = parse_url(request.authorization_endpoint, "the authorization endpoint")?;
    require_transport(&url, "the authorization endpoint")?;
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
pub(crate) fn pkce_pair() -> (String, String) {
    let verifier = random_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// A 32-byte random value as base64url without padding.
pub(crate) fn random_token() -> String {
    let mut bytes = [0_u8; RANDOM_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The tokens one code exchange returned.
#[derive(Clone, Debug, Default)]
pub(crate) struct TokenSet {
    /// The signed identity token, when the provider issued one.
    pub id_token: Option<String>,
    /// The bearer token the UserInfo endpoint accepts.
    pub access_token: Option<String>,
}

/// Exchanges one authorization code for tokens with `client_secret_post`.
#[allow(clippy::too_many_arguments)] // The wire request has this shape.
pub(crate) async fn exchange_code(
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
    let value = answer_json(response, "the token endpoint").await?;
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    /// The provider's stable subject identifier.
    pub subject: String,
    /// The account email the provider asserts, when it asserts one.
    pub email: Option<String>,
    /// `None` means the provider declared no usable `email_verified` claim.
    pub email_verified: Option<bool>,
    /// The display name the provider asserts, when it asserts one.
    pub name: Option<String>,
}

/// Everything one `id_token` verification checks.
pub(crate) struct IdTokenRules<'a> {
    /// The issuer expected in `iss`, or the Microsoft sentinel it stands in for.
    pub expected_issuer: &'a str,
    /// The client identifier `aud` must name.
    pub audience: &'a str,
    /// The one-time nonce the token must repeat, when the sign-in sent one.
    pub nonce: Option<&'a str>,
    /// Whether `expected_issuer` names a Microsoft multi-tenant sentinel.
    pub microsoft_multi_tenant: bool,
    /// The current UNIX time in seconds.
    pub now: i64,
}

/// Verifies one `id_token` and returns the identity facts it establishes.
///
/// The signature is verified against the provider's published keys; only
/// RS256, ES256, and ES384 are accepted. Then `iss`, `aud`, `exp`, `nbf`, and
/// `nonce` are checked. When the token carries no email and the provider
/// publishes a UserInfo endpoint, one UserInfo request completes the identity.
pub(crate) async fn verify_id_token(
    client: &reqwest::Client,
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

    let mut keys = cached_keys(client, &jwks_url, egress).await?;
    let key = match decoding_key_for(&keys, kid, header.alg) {
        Some(key) => key?,
        None => {
            // A provider rotates keys without notice; one early refresh is the
            // only retry this layer spends on an unknown key id.
            keys = fetch_keys(client, &jwks_url, egress).await?;
            match decoding_key_for(&keys, kid, header.alg) {
                Some(key) => key?,
                None => {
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
    if rules.microsoft_multi_tenant
        && !microsoft_tenant_matches_issuer(claims.tid.as_deref(), &claims.iss)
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
        && claims.azp.as_deref() != Some(rules.audience)
    {
        return Err(refused(
            "the identity token is issued for more than one client",
        ));
    }
    if claims.sub.is_empty() {
        return Err(refused("the identity token names no subject"));
    }

    let mut identity = Identity {
        subject: claims.sub,
        email: claims.email,
        email_verified: claims.email_verified,
        name: claims.name,
    };
    if let (None, Some(userinfo), Some(access_token)) = (
        &identity.email,
        endpoints.userinfo_endpoint.as_deref(),
        access_token,
    ) {
        let claims =
            userinfo_claims(client, userinfo, access_token, &identity.subject, egress).await?;
        identity.email_verified = claims.email_verified;
        if identity.name.is_none() {
            identity.name = claims.name;
        }
        identity.email = claims.email;
    }

    Ok(identity)
}

/// The claims of one `id_token` this layer trusts after verification.
#[derive(Debug, Deserialize)]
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
    /// The asserted display name.
    #[serde(default)]
    name: Option<String>,
}

/// The claims one UserInfo answer carries.
#[derive(Debug, Deserialize)]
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
}

/// The `aud` claim: one client, or several.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Audience {
    /// A token issued to one client.
    One(String),
    /// A token issued to several clients.
    Many(Vec<String>),
}

/// Reads the UserInfo claims one access token is allowed to see.
async fn userinfo_claims(
    client: &reqwest::Client,
    endpoint: &str,
    access_token: &str,
    subject: &str,
    egress: &SecurityPolicy,
) -> Result<UserInfoClaims, ProtocolError> {
    let url = parse_url(endpoint, "the user information endpoint")?;
    require_endpoint(&url, "the user information endpoint", egress)?;
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|_| ProtocolError::Unreachable)?;
    let value = answer_json(response, "the user information endpoint").await?;
    let claims = serde_json::from_value::<UserInfoClaims>(value)
        .map_err(|_| refused("the user information answer is not valid"))?;
    match claims.sub.as_deref() {
        Some(named) if named == subject => Ok(claims),
        Some(_) => Err(refused("the user information answer names another subject")),
        None => Err(refused("the user information answer names no subject")),
    }
}

/// Whether one `iss` claim names the issuer this sign-in expects.
fn issuer_allowed(issuer: &str, rules: &IdTokenRules<'_>) -> bool {
    if same_issuer(issuer, rules.expected_issuer) {
        return true;
    }

    rules.microsoft_multi_tenant && microsoft_multi_tenant_issuer(issuer, rules.expected_issuer)
}

/// Whether one Microsoft `iss` names the tenant its `tid` carries.
///
/// A multi-tenant sentinel stands for whichever tenant issued the token, so the
/// signed `tid` is what binds the two together; a token without one, or one
/// whose `iss` names another tenant, is refused.
fn microsoft_tenant_matches_issuer(tid: Option<&str>, issuer: &str) -> bool {
    let Some(tid) = tid.filter(|tid| !tid.is_empty()) else {
        return false;
    };
    let Ok(issuer) = reqwest::Url::parse(issuer) else {
        return false;
    };
    if issuer.scheme() != "https"
        || issuer.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || issuer.port().is_some()
        || issuer.query().is_some()
        || issuer.fragment().is_some()
        || !issuer.username().is_empty()
        || issuer.password().is_some()
    {
        return false;
    }
    let Some(segments) = issuer
        .path_segments()
        .map(|segments| segments.collect::<Vec<_>>())
    else {
        return false;
    };
    segments.len() == 2 && segments[0] == tid && segments[1] == "v2.0"
}

/// Whether one Microsoft `iss` claim names a tenant behind a multi-tenant
/// sentinel: the sentinel stands for any tenant GUID, and nothing else.
fn microsoft_multi_tenant_issuer(issuer: &str, expected: &str) -> bool {
    let (Ok(issuer), Ok(expected)) = (reqwest::Url::parse(issuer), reqwest::Url::parse(expected))
    else {
        return false;
    };
    if issuer.scheme() != "https"
        || expected.scheme() != "https"
        || issuer.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || expected.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || issuer.port().is_some()
        || expected.port().is_some()
        || issuer.query().is_some()
        || expected.query().is_some()
        || issuer.fragment().is_some()
        || expected.fragment().is_some()
        || !issuer.username().is_empty()
        || !expected.username().is_empty()
        || issuer.password().is_some()
        || expected.password().is_some()
    {
        return false;
    }
    let (Some((tenant, version)), Some((sentinel, sentinel_version))) =
        (tenant_path(&issuer), tenant_path(&expected))
    else {
        return false;
    };

    version == "v2.0"
        && sentinel_version == "v2.0"
        && matches!(sentinel, "common" | "organizations" | "consumers")
        && is_tenant_id(tenant)
}

/// The `<tenant>/<version>` path segments of one Microsoft issuer, if it has
/// exactly those two.
fn tenant_path(url: &reqwest::Url) -> Option<(&str, &str)> {
    let mut segments = url.path_segments()?;
    let tenant = segments.next()?;
    let version = segments.next()?;
    if segments.next().is_some() {
        return None;
    }

    Some((tenant, version))
}

/// Whether one text is the canonical GUID form Microsoft uses for a tenant.
fn is_tenant_id(tenant: &str) -> bool {
    let bytes = tenant.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// The decoding key one JWKS entry publishes for one algorithm, if the entry
/// names this `kid` and may verify that algorithm at all.
fn decoding_key_for(
    keys: &[Jwk],
    kid: &str,
    algorithm: Algorithm,
) -> Option<Result<DecodingKey, ProtocolError>> {
    let jwk = keys
        .iter()
        .find(|jwk| jwk.common.key_id.as_deref() == Some(kid))?;

    Some(decoding_key(jwk, algorithm))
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

/// One provider's signing keys and when they were fetched.
struct CachedKeys {
    /// When the keys were fetched.
    fetched: Instant,
    /// The public keys the provider published.
    keys: Vec<Jwk>,
}

/// The process-wide signing-key cache, keyed by `jwks_uri`.
fn jwks_cache() -> &'static tokio::sync::Mutex<HashMap<String, CachedKeys>> {
    static CACHE: OnceLock<tokio::sync::Mutex<HashMap<String, CachedKeys>>> = OnceLock::new();

    CACHE.get_or_init(|| tokio::sync::Mutex::new(HashMap::new()))
}

/// The cached keys of one `jwks_uri`, fetched when the cache entry is stale.
async fn cached_keys(
    client: &reqwest::Client,
    url: &reqwest::Url,
    egress: &SecurityPolicy,
) -> Result<Vec<Jwk>, ProtocolError> {
    {
        let cache = jwks_cache().lock().await;
        if let Some(entry) = cache.get(url.as_str())
            && entry.fetched.elapsed() < JWKS_TTL
        {
            return Ok(entry.keys.clone());
        }
    }

    fetch_keys(client, url, egress).await
}

/// Fetches one `jwks_uri`, caches its keys, and returns them.
async fn fetch_keys(
    client: &reqwest::Client,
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
    let value = answer_json(response, "the signing key endpoint").await?;
    let set = serde_json::from_value::<JwkSet>(value)
        .map_err(|_| refused("the signing key set is not valid"))?;
    if set.keys.is_empty() {
        return Err(refused("the signing key set is empty"));
    }
    jwks_cache().lock().await.insert(
        url.as_str().to_owned(),
        CachedKeys {
            fetched: Instant::now(),
            keys: set.keys.clone(),
        },
    );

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

    answer_json(response, what).await
}

/// Reads one answer's JSON, refusing a server error, a non-2xx status, an
/// unreadable body, an oversized body, or invalid JSON.
async fn answer_json(response: reqwest::Response, what: &str) -> Result<Value, ProtocolError> {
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
    let body = read_capped(response).await?;
    serde_json::from_slice(&body).map_err(|_| refused(format!("{what}'s answer is not valid JSON")))
}

/// Reads one answer body under the size cap.
async fn read_capped(mut response: reqwest::Response) -> Result<Vec<u8>, ProtocolError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ProtocolError::Unreachable)?
    {
        if body.len().saturating_add(chunk.len()) > MAX_ANSWER_BYTES {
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

/// Whether one JSON value is a boolean or the strings "true"/"false".
///
/// Some providers publish `email_verified` as text; both spellings carry the
/// same fact, and any other value means the provider declared nothing usable.
fn flexible_bool(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(value) => Some(*value),
        Value::String(value) if value.eq_ignore_ascii_case("true") => Some(true),
        Value::String(value) if value.eq_ignore_ascii_case("false") => Some(false),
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
    require_transport(url, what)?;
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

/// Accepts one address as HTTPS anywhere, or HTTP on a loopback address, with
/// no credentials and no fragment.
fn require_transport(url: &reqwest::Url, what: &str) -> Result<(), ProtocolError> {
    let transport = match url.scheme() {
        "https" => url.has_host(),
        "http" => url.has_host() && is_loopback(url),
        _ => false,
    };
    if !transport
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(refused(format!(
            "{what} must be an https:// address, or http:// on a loopback address, with no \
             credentials or fragment"
        )));
    }

    Ok(())
}

/// Whether the URL's host is this machine.
fn is_loopback(url: &reqwest::Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback()),
        None => false,
    }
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
/// A Microsoft multi-tenant issuer publishes its tenant template in place of
/// the sentinel it was asked for. That substitution belongs to discovery only:
/// a signed `id_token` names one concrete tenant and is checked against `tid`.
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
    microsoft_sentinel_issuer(&published, &requested)
        || microsoft_sentinel_issuer(&requested, &published)
}

/// The tenant segment Microsoft's multi-tenant discovery document publishes.
///
/// Parsed as a URL the braces arrive percent-encoded, so both spellings of the
/// template name the same document.
const MICROSOFT_TENANT_TEMPLATE: &str = "{tenantid}";
const MICROSOFT_TENANT_TEMPLATE_ENCODED: &str = "%7Btenantid%7D";

/// Whether one issuer is the published template of the other's sentinel.
fn microsoft_sentinel_issuer(published: &reqwest::Url, requested: &reqwest::Url) -> bool {
    if published.scheme() != "https"
        || requested.scheme() != "https"
        || published.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || requested.host_str() != Some(MICROSOFT_ISSUER_HOST)
        || published.port().is_some()
        || requested.port().is_some()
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
        && requested[0] != MICROSOFT_TENANT_TEMPLATE
        && requested[0] != MICROSOFT_TENANT_TEMPLATE_ENCODED
        && published[1] == "v2.0"
        && requested[1] == "v2.0"
}

/// The GitHub OAuth 2.0 endpoints one sign-in calls.
#[derive(Clone, Debug)]
pub(crate) struct GitHubEndpoints {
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitHubUser {
    /// The numeric account id as text; `login` is mutable and never the subject.
    pub subject: String,
    /// The account's current login name.
    pub login: String,
    /// The profile's display name, when it has one.
    pub name: Option<String>,
}

/// Builds the URL the browser opens for a GitHub authorization request.
///
/// GitHub's OAuth 2.0 authorization does not take a nonce, and its code
/// exchange sends no PKCE verifier, so neither a nonce nor a challenge is
/// claimed here; the state and the redirect rule still apply.
pub(crate) async fn github_authorize_url(
    request: &AuthorizeRequest<'_>,
    endpoints: &GitHubEndpoints,
) -> Result<String, ProtocolError> {
    let mut url = parse_url(&endpoints.authorize, "the authorization endpoint")?;
    require_transport(&url, "the authorization endpoint")?;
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
pub(crate) async fn github_exchange_code(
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
    let value = answer_json(response, "the GitHub token endpoint").await?;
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
pub(crate) async fn github_user(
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
pub(crate) async fn github_primary_verified_email(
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

    answer_json(response, "the GitHub endpoint").await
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
    use rsa::pkcs1::EncodeRsaPrivateKey as _;
    use rsa::traits::PublicKeyParts as _;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use sha2::Sha256;
    use tokio::net::TcpListener;

    use super::*;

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
            let private = rsa::PrivateKey::new(&mut rand::rng(), 2048).expect("a test RSA key");
            let der = private.to_pkcs1_der().expect("a PKCS#1 key");

            TestKey {
                kid: "rsa-1",
                encoding: EncodingKey::from_rsa_der(der.as_bytes()),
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
            microsoft_multi_tenant: false,
            now,
        }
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
        // A token's tenant and issuer name each other.
        assert!(microsoft_tenant_matches_issuer(
            Some("7f1d2c3b-0000-4000-8000-000000000000"),
            "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0"
        ));
        assert!(!microsoft_tenant_matches_issuer(
            None,
            "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0"
        ));
        assert!(!microsoft_tenant_matches_issuer(
            Some("7f1d2c3b-0000-4000-8000-000000000000"),
            "https://login.microsoftonline.com/other-tenant/v2.0"
        ));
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

        let url = authorize_url(&request).expect("an authorization URL");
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
        let url = authorize_url(&bare).expect("an authorization URL");
        assert!(!url.contains("nonce="), "{url}");
        assert!(!url.contains("scope="), "{url}");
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
        let endpoints = idp.endpoints_without_userinfo();
        let issuer = idp.issuer();
        let rules = rules(&issuer, now);
        let rsa_token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));
        verify_id_token(&client, &endpoints, &rsa_token, &rules, None, &egress())
            .await
            .expect("an RS256 identity");
        assert_eq!(idp.jwks_fetches(), 1);

        // The provider rotates: an ES256 key joins the published set.
        idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone(), ec_key().jwk.clone()] }));
        let ec_token = id_token(ec_key(), Algorithm::ES256, &claims(&idp.issuer(), now));
        verify_id_token(&client, &endpoints, &ec_token, &rules, None, &egress())
            .await
            .expect("an ES256 identity after rotation");
        assert_eq!(idp.jwks_fetches(), 2, "the unknown key id refreshes once");

        // The refreshed set still publishes the key an older token names.
        verify_id_token(&client, &endpoints, &rsa_token, &rules, None, &egress())
            .await
            .expect("an RS256 identity from the rotated set");
        assert_eq!(idp.jwks_fetches(), 2);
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
            "padding": "x".repeat(70_000),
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
        let url = github_authorize_url(&request, &endpoints)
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

    #[test]
    fn microsoft_multi_tenant_issuers_accept_only_a_tenant_guid() {
        let sentinel = rules("https://login.microsoftonline.com/common/v2.0", 0);
        let mut sentinel = IdTokenRules {
            microsoft_multi_tenant: true,
            ..sentinel
        };
        sentinel.nonce = None;
        let tenant = "https://login.microsoftonline.com/72f988bf-86f1-41af-91ab-2d7cd011db47/v2.0";
        assert!(issuer_allowed(tenant, &sentinel));
        assert!(issuer_allowed(
            "https://login.microsoftonline.com/common/v2.0",
            &sentinel
        ));
        assert!(!issuer_allowed(
            "https://login.microsoftonline.com/not-a-tenant/v2.0",
            &sentinel
        ));
        assert!(!issuer_allowed(
            "https://another.example/72f988bf-86f1-41af-91ab-2d7cd011db47/v2.0",
            &sentinel
        ));
        assert!(!issuer_allowed(
            "https://login.microsoftonline.com/72f988bf-86f1-41af-91ab-2d7cd011db47/v1.0",
            &sentinel
        ));
        let mut single = IdTokenRules {
            microsoft_multi_tenant: false,
            ..sentinel
        };
        single.expected_issuer = "https://login.microsoftonline.com/common/v2.0";
        assert!(!issuer_allowed(tenant, &single));

        // A configured specific tenant expects exactly that tenant.
        let specific = IdTokenRules {
            expected_issuer: tenant,
            audience: AUDIENCE,
            nonce: None,
            microsoft_multi_tenant: true,
            now: 0,
        };
        assert!(issuer_allowed(tenant, &specific));
        assert!(!issuer_allowed(
            "https://login.microsoftonline.com/11111111-1111-1111-1111-111111111111/v2.0",
            &specific
        ));
    }
}
