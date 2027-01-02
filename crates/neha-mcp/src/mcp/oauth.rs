//! The OAuth 2.1 sign-in an MCP server asks for.
//!
//! A Plugin's MCP server may answer the first unauthenticated request with
//! `401 Unauthorized` and name the protected resource metadata that says which
//! authorization server speaks for it. This module walks one sign-in along that
//! path: discover the metadata, register a public client, build the browser's
//! authorization URL with PKCE, and exchange the callback's code for a bearer
//! token. It owns no callback server and keeps nothing between calls except the
//! public client it registered, so the caller holds the [`SignInPlan`] across
//! the two browser hops and decides where the token lives. The redirect URI it
//! plans carries a stable key derived from the discovered issuer, so a client
//! that serves one callback base for several issuers still binds every
//! authorization response to the issuer it was discovered from.
//!
//! One rule governs every address: an endpoint is HTTPS, or HTTP on a loopback
//! address, and carries no user information. A metadata request never follows a
//! redirect. PKCE is S256, and the authorization code is bound to the MCP
//! server's canonical URL as the RFC 8707 resource. A failure is a fixed
//! message: no token, verifier, state, authorization code, or URL carrying a
//! query or user information enters one.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use neha::record::OAuthTokenAuthMethod;
use rand::Rng as _;
use reqwest::header::{
    ACCEPT, AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, WWW_AUTHENTICATE,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::SecurityPolicy;
use crate::net::{
    apply_outbound_policy, endpoint_is_allowed, find_policy_error, public_address, url_is_loopback,
};

use super::{PROTOCOL_VERSION, header_class};

/// The path prefix of the Space's stateless Client ID Metadata Documents.
///
/// A client's `client_id` is
/// `https://<origin>/.well-known/neha-oauth-client/<issuer_key>.json`. The
/// Space serves the document at that address without authentication, and the
/// authorization server fetches it to learn the redirect URI and the public
/// client's properties. The path carries only the public issuer key: no query,
/// no secret, and no per-flow state.
pub const CLIENT_METADATA_PATH: &str = "/.well-known/neha-oauth-client";

/// The fixed refusal a browser sign-in without a public HTTPS Space origin
/// reports when the authorization server requires a Client ID Metadata
/// Document.
///
/// A terminal sign-in uses a loopback callback and relays this refusal as its
/// own loopback limit instead.
pub const CLIENT_METADATA_ORIGIN_REQUIRED: &str = "the authorization server requires a client \
     metadata document, which needs a public HTTPS Space origin";

/// How long one metadata request may wait for its answer.
const METADATA_TIMEOUT: Duration = Duration::from_secs(10);

/// How long one sign-in step may wait for every answer it needs.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

/// The largest answer this client reads for one request.
const MAX_ANSWER_BYTES: usize = 1024 * 1024;

/// The random bytes one `state` or PKCE verifier starts with.
const RANDOM_BYTES: usize = 32;

/// The most public clients one [`OAuthClient`] remembers.
///
/// A sign-in registers at most one client, so the bound is a memory bound on a
/// long-lived client rather than a security one: the oldest registration is
/// evicted when the cache is full.
const MAX_REGISTRATIONS: usize = 64;

/// The token endpoint's OAuth error codes a refusal may quote.
///
/// The authorization server's answer is provider text. Only a code from this
/// fixed list is ever repeated to a caller; any other text is dropped and the
/// refusal keeps its fixed message.
const KNOWN_REFUSALS: [&str; 7] = [
    "invalid_request",
    "invalid_client",
    "invalid_grant",
    "unauthorized_client",
    "unsupported_grant_type",
    "invalid_scope",
    "invalid_target",
];

/// The stable key that binds one authorization server's redirect URI to its
/// issuer.
///
/// The key is the first 16 lowercase hexadecimal characters of the SHA-256
/// digest of the exact issuer string. It is a public, deterministic path
/// segment: a callback route checks the `{issuer_key}` segment against the
/// plan's issuer, so a client with several issuers cannot hand one issuer's
/// authorization response to another. Hashing the exact issuer (rather than a
/// normalized URL) keeps two strings that differ in any byte distinct, which is
/// what the mix-up defense needs.
#[must_use]
pub fn issuer_key(issuer: &str) -> String {
    /// The first eight digest bytes, which are sixteen hexadecimal characters.
    const KEY_BYTES: usize = 8;
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let digest = Sha256::digest(issuer.as_bytes());
    let mut key = String::with_capacity(KEY_BYTES * 2);
    for byte in &digest[..KEY_BYTES] {
        key.push(char::from(HEX[usize::from(byte >> 4)]));
        key.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    key
}

/// One signed-in browser flow's server-side parameters.
#[derive(Clone)]
pub struct SignInPlan {
    /// The authorization server URL the browser opens.
    pub authorize_url: reqwest::Url,
    /// The opaque value the callback must return unchanged.
    pub state: String,
    /// The PKCE verifier whose S256 digest the browser carried.
    pub code_verifier: String,
    /// The token endpoint the authorization code is exchanged at.
    pub token_endpoint: reqwest::Url,
    /// The OAuth client the flow was planned for: a dynamically registered
    /// public client, or one a Space Admin or Deployment Operator
    /// preconfigured.
    pub client_id: String,
    /// The confidential client's secret, when a preconfigured client presents
    /// one. It is never printed for a log.
    pub client_secret: Option<String>,
    /// How the client authenticates the token request.
    pub auth_method: OAuthTokenAuthMethod,
    /// The scope the authorization request asks for, when it asks for one.
    pub scope: Option<String>,
    /// Whether the authorization and token requests carry the RFC 8707
    /// `resource`.
    pub send_resource: bool,
    /// The redirect URI the browser returns to: the caller's base with
    /// `/{issuer_key}/callback` appended. The `{issuer_key}` path segment is
    /// checked against this plan's [`issuer`](SignInPlan::issuer) by the
    /// callback route before the code is exchanged, so one client's several
    /// issuers keep their authorization responses apart.
    pub redirect_uri: String,
    /// The canonical MCP server URL every request binds the token to.
    pub resource: String,
    /// The Space client this flow used, when it used one. The callback checks
    /// it is still the Space's client before writing the credential.
    pub space_client: Option<SignInSpaceClient>,
    /// Where the client came from, stored on the envelope.
    pub client_source: OAuthClientSource,
    /// The validated issuer identifier: the authorization server the metadata
    /// named, byte for byte. A callback's `iss` parameter must equal it.
    pub issuer: String,
    /// Whether the callback must require the RFC 9207 `iss` parameter.
    ///
    /// True when the authorization server's RFC 8414 metadata advertised
    /// `authorization_response_iss_parameter_supported`. An authorization
    /// response from such a server always carries `iss`, so the callback/finish
    /// layers enforce it as a requirement: the parameter must be present and
    /// equal [`issuer`](SignInPlan::issuer), and an answer that omits it is
    /// refused. A false value only means the callback cannot require the
    /// parameter; a present `iss` still has to equal the issuer.
    pub iss_required: bool,
}

impl std::fmt::Debug for SignInPlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The authorize URL carries the state and the challenge, the verifier
        // stands in for the token during the flow, and a confidential client
        // carries its secret: a plan printed for a log must show none of them.
        formatter
            .debug_struct("SignInPlan")
            .field("authorize_url", &"<redacted>")
            .field("state", &"<redacted>")
            .field("code_verifier", &"<redacted>")
            .field("token_endpoint", &self.token_endpoint)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("auth_method", &self.auth_method)
            .field("scope", &self.scope)
            .field("send_resource", &self.send_resource)
            .field("redirect_uri", &self.redirect_uri)
            .field("resource", &self.resource)
            .field("issuer", &self.issuer)
            .field("iss_required", &self.iss_required)
            .finish()
    }
}

/// Where one envelope's OAuth client came from.
///
/// It decides which credential a later refresh may present: a Space client's
/// Vault secret, a Deployment client's configuration secret, or no secret for
/// a dynamically registered public client or a Client ID Metadata Document
/// client. The Vault lives outside this crate, so the value only names the
/// source.
///
/// A Client ID Metadata Document client stores [`Dynamic`](Self::Dynamic): its
/// `client_id` is the public metadata document URL and it has no secret, so a
/// refresh presents the stored `client_id` with `token_endpoint_auth_method:
/// none` exactly as it does for a dynamically registered public client. Reusing
/// the value keeps every credential an older Space wrote decodable and lets an
/// older Space refresh a CIMD credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthClientSource {
    /// The Space's Admin configured it.
    Space,
    /// A member configured it for their own sign-in on a Space server.
    User,
    /// The Deployment Operator's configuration supplies it.
    Deployment,
    /// The Space registered it dynamically, or its client identifier is a
    /// Client ID Metadata Document; either way the client has no secret.
    Dynamic,
}

/// The OAuth client one sign-in uses.
///
/// A provider that does not register clients dynamically needs a client an
/// Admin preconfigured for the Space or an Operator preconfigured for the
/// deployment; every other server registers a public client for the flow. The
/// choice also carries the scope to ask for, which wins over the scope
/// discovery names, and whether the RFC 8707 `resource` travels with the
/// request.
#[derive(Clone, PartialEq, Eq)]

pub struct OAuthClientChoice {
    /// The client identifier, or `None` to register a public client for this
    /// flow.
    pub client_id: Option<String>,
    /// The confidential client's secret, when it presents one.
    pub client_secret: Option<String>,
    /// How the client authenticates the token request.
    pub auth_method: OAuthTokenAuthMethod,
    /// The scope the client asks for; `None` asks for what discovery names.
    pub scopes: Option<String>,
    /// Whether the authorization request carries the RFC 8707 `resource`.
    pub send_resource: bool,
    /// The Space client the flow used, when it used one.
    ///
    /// A sign-in that finishes after that client is changed or cleared must
    /// not write a credential for the old identity.
    pub space_client: Option<SignInSpaceClient>,
    /// Where the client came from, stored on the envelope so a refresh uses
    /// the same kind of credential.
    pub client_source: OAuthClientSource,
    /// The public HTTPS origin that serves this Space's Client ID Metadata
    /// Documents, when this flow may use one.
    ///
    /// `None` keeps the flow on a configured client or dynamic registration:
    /// loopback command line flows and Spaces without a public HTTPS origin
    /// cannot be fetched by an authorization server. When the authorization
    /// server advertises `client_id_metadata_document_supported: true` and
    /// publishes no registration endpoint, the flow's `client_id` becomes
    /// [`client_metadata_document_url`] at this origin.
    pub client_metadata_origin: Option<String>,
}

/// The Space-level client one sign-in was planned with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignInSpaceClient {
    /// Which client slot the flow used: the Space's shared client or the
    /// member's personal override.
    pub source: OAuthClientSource,
    /// The client identifier the plan used.
    pub client_id: String,
    /// How the client authenticates the token request.
    pub auth_method: OAuthTokenAuthMethod,
    /// The scopes the client asks for.
    pub scopes: Option<String>,
    /// Whether the client has a stored secret.
    pub has_secret: bool,
    /// The configuration write this flow saw.
    pub generation: Option<neha::id::Id>,
}

impl OAuthClientChoice {
    /// Returns the choice that registers a public client for one flow.
    #[must_use]
    pub fn dynamic() -> Self {
        Self {
            client_id: None,
            client_secret: None,
            auth_method: OAuthTokenAuthMethod::None,
            scopes: None,
            send_resource: true,
            space_client: None,
            client_source: OAuthClientSource::Dynamic,
            client_metadata_origin: None,
        }
    }
}

impl std::fmt::Debug for OAuthClientChoice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The choice may carry a client secret: a value printed for a log shows
        // only that one exists.
        formatter
            .debug_struct("OAuthClientChoice")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("auth_method", &self.auth_method)
            .field("scopes", &self.scopes)
            .field("send_resource", &self.send_resource)
            .field("client_metadata_origin", &self.client_metadata_origin)
            .finish()
    }
}

/// The tokens one code exchange or refresh answered.
#[derive(Clone, PartialEq, Eq)]
pub struct OAuthTokenResponse {
    /// The bearer token a request carries.
    pub access_token: String,
    /// A refresh token, when the authorization server issued or rotated one.
    pub refresh_token: Option<String>,
    /// The access token's lifetime in seconds, when the server named one.
    pub expires_in: Option<i64>,
    /// The scope the authorization server granted, when it named one.
    pub scope: Option<String>,
}

impl std::fmt::Debug for OAuthTokenResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Both tokens are credentials: a response printed for a log names
        // neither.
        formatter
            .debug_struct("OAuthTokenResponse")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish()
    }
}

/// What one MCP server's authorization metadata says about signing in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizationInfo {
    /// The validated issuer identifier.
    pub issuer: String,
    /// The authorization endpoint the browser opens.
    pub authorization_endpoint: String,
    /// The token endpoint a code is exchanged at.
    pub token_endpoint: String,
    /// Whether the authorization server registers clients dynamically.
    pub registration_supported: bool,
    /// Whether the authorization server accepts a Client ID Metadata Document
    /// as the client identifier.
    pub client_id_metadata_document_supported: bool,
    /// The scopes the authorization server advertises.
    pub scopes_supported: Vec<String>,
    /// The issuer-bound redirect URI a preconfigured client must register.
    pub redirect_uri: String,
}

/// An OAuth 2.1 client for the MCP servers a Space reaches.
///
/// The client holds one connection pool and the public clients it registered,
/// so one OAuth client may serve many sign-ins. [`OAuthClient::begin`] starts a
/// flow and hands every value the callback needs back to the caller in the
/// [`SignInPlan`]; short-lived browser bindings live in the authentication state
/// backend.
/// The fields one refresh needs from a stored OAuth credential.
///
/// The Vault envelope lives in the Space, so this crate receives the values
/// rather than depending on the credential's storage type.
pub struct RefreshRequest<'a> {
    /// The refresh token, when the credential holds one.
    pub refresh_token: Option<&'a str>,
    /// The token endpoint the credential was issued at.
    pub token_endpoint: &'a str,
    /// Whether the token and refresh requests carry the RFC 8707 resource.
    pub send_resource: bool,
    /// The canonical MCP server URL.
    pub resource: &'a str,
    /// The client the credential was issued to.
    pub client_id: &'a str,
    /// How the client authenticates at the token endpoint.
    pub auth_method: OAuthTokenAuthMethod,
}

pub struct OAuthClient {
    /// The one connection pool every request of a sign-in shares, built on
    /// first use so a Space that never signs in does not build a TLS pool.
    http: std::sync::Arc<OnceLock<std::sync::Arc<reqwest::Client>>>,
    /// The outbound address policy this deployment enforces on OAuth endpoints.
    security: SecurityPolicy,
    /// The public clients registered for one issuer and redirect URI.
    registrations: Mutex<RegistrationCache>,
    /// The short-lived browser bindings for pending sign-ins.
    nonces: std::sync::Arc<dyn crate::auth_state::AuthStateBackend>,
}

/// The public clients one [`OAuthClient`] remembers, oldest first.
///
/// A registration is keyed by issuer, redirect URI, and the scope it was
/// registered for. The redirect URI carries the issuer's key, so two issuers
/// that share a redirect base still keep separate registrations, and a server
/// that asks for another scope gets the client registered for that scope rather
/// than one registered for a different set. The cache is bounded: the oldest
/// registration is evicted before a new one beyond the bound is added, so a
/// client that signs in to many issuers keeps a fixed memory.
struct RegistrationCache {
    /// The registered client ids, with the order they were added.
    entries: Vec<((String, String, String), String)>,
}

impl RegistrationCache {
    /// An empty cache.
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// The client id registered for one issuer, redirect URI, and scope.
    fn get(&self, issuer: &str, redirect_uri: &str, scope_key: &str) -> Option<String> {
        self.entries
            .iter()
            .find(
                |((registered_issuer, registered_redirect, registered_scope), _)| {
                    registered_issuer == issuer
                        && registered_redirect == redirect_uri
                        && registered_scope == scope_key
                },
            )
            .map(|(_, client_id)| client_id.clone())
    }

    /// Remembers one registration, evicting the oldest when the cache is full.
    fn insert(&mut self, issuer: &str, redirect_uri: &str, scope_key: &str, client_id: &str) {
        if let Some(((_, _, _), registered)) = self.entries.iter_mut().find(
            |((registered_issuer, registered_redirect, registered_scope), _)| {
                registered_issuer == issuer
                    && registered_redirect == redirect_uri
                    && registered_scope == scope_key
            },
        ) {
            *registered = client_id.to_owned();
            return;
        }
        if self.entries.len() >= MAX_REGISTRATIONS {
            // `entries` is ordered by insertion, so the first entry is the
            // oldest registration.
            self.entries.remove(0);
        }
        self.entries.push((
            (
                issuer.to_owned(),
                redirect_uri.to_owned(),
                scope_key.to_owned(),
            ),
            client_id.to_owned(),
        ));
    }
}

impl OAuthClient {
    /// Builds a client for one or more sign-ins.
    ///
    /// An address is HTTPS, or HTTP on a loopback address; a redirect is never
    /// followed, so a metadata or token answer cannot move the request to an
    /// address the rule did not admit. A metadata request may wait ten seconds,
    /// and one sign-in step thirty.
    #[must_use]
    pub fn new() -> Self {
        Self::with_policy(SecurityPolicy::default())
    }

    /// Builds a client under one deployment's egress policy.
    ///
    /// With `allow_private_endpoints` false, the pool resolves public
    /// addresses only and every endpoint is checked for an IP literal before
    /// it is called. A Local or single-Space Standalone deployment keeps the
    /// loopback reach a local MCP server needs.
    #[must_use]
    pub fn with_policy(security: SecurityPolicy) -> Self {
        Self {
            http: std::sync::Arc::new(OnceLock::new()),
            security,
            registrations: Mutex::new(RegistrationCache::new()),
            nonces: crate::auth_state::local(),
        }
    }

    /// Builds OAuth state around an existing connection pool.
    #[must_use]
    pub fn with_http(http: std::sync::Arc<reqwest::Client>, security: SecurityPolicy) -> Self {
        let cell = OnceLock::new();
        let _ = cell.set(http);
        Self {
            http: std::sync::Arc::new(cell),
            security,
            registrations: Mutex::new(RegistrationCache::new()),
            nonces: crate::auth_state::local(),
        }
    }

    /// Builds OAuth state around a lazily initialized shared connection pool.
    #[must_use]
    pub fn with_lazy_http(
        http: std::sync::Arc<OnceLock<std::sync::Arc<reqwest::Client>>>,
        security: SecurityPolicy,
    ) -> Self {
        Self {
            http,
            security,
            registrations: Mutex::new(RegistrationCache::new()),
            nonces: crate::auth_state::local(),
        }
    }

    fn http(&self) -> &std::sync::Arc<reqwest::Client> {
        self.http
            .get_or_init(|| std::sync::Arc::new(build_http_client(&self.security)))
    }

    /// Replaces the transient nonce backend.
    pub fn set_nonces(&mut self, nonces: std::sync::Arc<dyn crate::auth_state::AuthStateBackend>) {
        self.nonces = nonces;
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn http_for_test(&self) -> &std::sync::Arc<reqwest::Client> {
        self.http()
    }

    /// Remembers the browser binding for one pending sign-in.
    pub async fn remember_nonce(
        &self,
        scope: &str,
        sign_in: neha::id::Id,
        nonce: &str,
        ttl: Duration,
    ) -> Result<(), String> {
        self.nonces
            .sweep()
            .await
            .map_err(|error| error.to_string())?;
        self.nonces
            .put(
                &format!("oauth-nonce:{scope}"),
                &sign_in.to_string(),
                nonce.as_bytes().to_vec(),
                crate::auth_state::unix_micros_now()
                    + i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX),
            )
            .await
            .map_err(|error| error.to_string())
    }

    /// Returns one live browser binding.
    pub async fn nonce(&self, scope: &str, sign_in: neha::id::Id) -> Option<String> {
        let bytes = self
            .nonces
            .get(&format!("oauth-nonce:{scope}"), &sign_in.to_string())
            .await
            .ok()?;
        String::from_utf8(bytes?).ok()
    }

    /// Forgets one browser binding after its flow settles.
    pub async fn forget_nonce(&self, scope: &str, sign_in: neha::id::Id) {
        let _ = self
            .nonces
            .remove(&format!("oauth-nonce:{scope}"), &sign_in.to_string())
            .await;
    }

    /// Starts one sign-in and returns the parameters the browser flow needs.
    ///
    /// The method asks the MCP server for its protected resource metadata,
    /// selects its authorization server, settles the scope the request asks
    /// for, and uses the OAuth client `choice` names (or registers a public one
    /// for the issuer-bound redirect URI). The authorization URL is built with
    /// a fresh `state` and PKCE verifier. The plan also carries whether the
    /// authorization server's metadata requires the RFC 9207 `iss` parameter in
    /// the authorization response.
    ///
    /// `redirect_base` is the public address the callback is served under,
    /// without the issuer-bound tail: the plan's
    /// [`redirect_uri`](SignInPlan::redirect_uri) is this base with
    /// `/{issuer_key}/callback` appended after trailing slashes are trimmed.
    /// The base must carry no query or fragment. The caller's callback route
    /// checks the path's `{issuer_key}` segment against the plan's issuer.
    ///
    /// `headers` are the fixed headers a package configures for its MCP
    /// server. Only a header [`header_class`] leaves unclassified is sent on
    /// the unauthenticated `initialize` request: a header the client owns or
    /// the credential class covers is dropped, and the client's own framing
    /// headers are written last.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Unreachable`] when a server cannot be reached in
    /// time, and [`OAuthError::Protocol`] when an answer does not meet the
    /// metadata, transport, PKCE, or client-registration rules.
    pub async fn begin(
        &self,
        mcp_url: &str,
        redirect_base: &str,
        headers: &BTreeMap<String, String>,
        choice: &OAuthClientChoice,
    ) -> Result<SignInPlan, OAuthError> {
        let target = Target::parse(mcp_url, &self.security)?;
        validate_redirect_base(redirect_base)?;

        match tokio::time::timeout(
            STEP_TIMEOUT,
            self.begin_flow(&target, redirect_base, headers, choice),
        )
        .await
        {
            Ok(plan) => plan,
            Err(_) => Err(unreachable_error("the sign-in did not finish in time")),
        }
    }

    /// Reads what one MCP server's authorization metadata says about signing
    /// in, without registering a client or starting a flow.
    ///
    /// The answer names the issuer, the endpoints, whether a client can be
    /// registered dynamically, whether it accepts a Client ID Metadata Document,
    /// the scopes the authorization server advertises, and the issuer-bound
    /// redirect URI a preconfigured client must register. `redirect_base`
    /// follows [`begin`](OAuthClient::begin)'s rule.
    ///
    /// # Errors
    ///
    /// Returns the failure [`begin`](OAuthClient::begin) would report for the
    /// same discovery.
    pub async fn authorization_info(
        &self,
        mcp_url: &str,
        redirect_base: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<AuthorizationInfo, OAuthError> {
        let target = Target::parse(mcp_url, &self.security)?;
        validate_redirect_base(redirect_base)?;
        let discovery = match tokio::time::timeout(
            STEP_TIMEOUT,
            self.discover(&target, redirect_base, headers),
        )
        .await
        {
            Ok(discovery) => discovery?,
            Err(_) => {
                return Err(unreachable_error(
                    "the authorization metadata did not arrive in time",
                ));
            }
        };
        // The authorization server's own list is what a client may ask for; a
        // server that publishes none leaves the resource's list as the only
        // scope information there is.
        let scopes_supported = if discovery.server_scopes.is_empty() {
            discovery.resource_scopes
        } else {
            discovery.server_scopes
        };

        Ok(AuthorizationInfo {
            issuer: discovery.issuer,
            authorization_endpoint: discovery.authorize_endpoint.to_string(),
            token_endpoint: discovery.token_endpoint.to_string(),
            registration_supported: discovery.registration_endpoint.is_some(),
            client_id_metadata_document_supported: discovery.client_id_metadata_document_supported,
            scopes_supported,
            redirect_uri: discovery.redirect_uri,
        })
    }

    /// Whether one MCP server publishes protected resource metadata.
    ///
    /// A server may answer an anonymous handshake and still require a bearer
    /// for its tools (Google's Gmail MCP does). The standard well-known
    /// address is the advertisement that says so without another handshake.
    /// Only the status of that document is read; a server that publishes none
    /// is an ordinary anonymous server, not an error.
    pub async fn advertises_authorization(
        &self,
        mcp_url: &str,
        headers: &BTreeMap<String, String>,
    ) -> bool {
        let Ok(target) = Target::parse(mcp_url, &self.security) else {
            return false;
        };
        let Ok(addresses) = protected_resource_metadata_urls(&target.url) else {
            return false;
        };
        let fetch = async {
            let mut addresses = addresses.into_iter();
            let path_address = addresses.next()?;
            match self
                .advertised_metadata(&path_address, &target, headers)
                .await
            {
                Advertisement::Found => Some(()),
                // RFC 9728 permits the origin-root document as the fallback,
                // and only a definite 404 at the path-scoped address says the
                // fallback is needed. Every other answer ends the check.
                Advertisement::NotFound => {
                    let root_address = addresses.next()?;
                    match self
                        .advertised_metadata(&root_address, &target, headers)
                        .await
                    {
                        Advertisement::Found => Some(()),
                        _ => None,
                    }
                }
                Advertisement::Absent => None,
            }
        };
        // A listing asks this for every anonymous server, so the check cannot
        // wait the full metadata budget behind a server that stalls.
        const ADVERTISEMENT_TIMEOUT: Duration = Duration::from_secs(5);
        tokio::time::timeout(ADVERTISEMENT_TIMEOUT, fetch)
            .await
            .is_ok_and(|found| found.is_some())
    }

    /// What one protected-resource metadata address advertised.
    ///
    /// Only `NotFound` permits the origin-root fallback: a server error,
    /// transport or policy failure, or document that does not describe this
    /// resource is an answer at the path-scoped address too.
    async fn advertised_metadata(
        &self,
        address: &reqwest::Url,
        target: &Target,
        headers: &BTreeMap<String, String>,
    ) -> Advertisement {
        let response = match self
            .http()
            .get(address.clone())
            .headers(configured_headers(headers))
            .send()
            .await
        {
            Ok(response) => response,
            Err(_) => return Advertisement::Absent,
        };
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Advertisement::NotFound;
        }
        if !status.is_success() {
            return Advertisement::Absent;
        }
        let Ok(body) = read_body(response).await else {
            return Advertisement::Absent;
        };
        let Ok(document) = serde_json::from_slice::<Value>(&body) else {
            return Advertisement::Absent;
        };
        // The document must describe this resource and name an authorization
        // server; anything else is not an advertisement for this server's tools.
        if document.get("resource").and_then(Value::as_str) != Some(&target.resource) {
            return Advertisement::Absent;
        }
        let Some(servers) = document
            .get("authorization_servers")
            .and_then(Value::as_array)
        else {
            return Advertisement::Absent;
        };
        if servers.is_empty() {
            Advertisement::Absent
        } else {
            Advertisement::Found
        }
    }

    /// Exchanges one callback's authorization code for the tokens the flow
    /// asked for.
    ///
    /// The form carries the PKCE verifier, the resource the plan bound the flow
    /// to (unless the client opted out), and the client authentication the plan
    /// recorded. The token endpoint's transport rule is checked again here, and
    /// the plan's [`issuer`](SignInPlan::issuer) is not needed: the caller
    /// compares the callback's `iss` parameter with it before this exchange.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Unreachable`] when the token endpoint cannot be
    /// reached in time, [`OAuthError::Refused`] when it answers with an OAuth
    /// error, and [`OAuthError::Protocol`] when its answer does not fit the
    /// token response rules.
    pub async fn finish(
        &self,
        plan: &SignInPlan,
        code: &str,
    ) -> Result<OAuthTokenResponse, OAuthError> {
        match tokio::time::timeout(STEP_TIMEOUT, self.finish_flow(plan, code)).await {
            Ok(token) => token,
            Err(_) => Err(unreachable_error(
                "the token request did not finish in time",
            )),
        }
    }

    /// Performs one sign-in's discovery, scope negotiation, client resolution,
    /// registration, and URL construction.
    async fn begin_flow(
        &self,
        target: &Target,
        redirect_base: &str,
        headers: &BTreeMap<String, String>,
        choice: &OAuthClientChoice,
    ) -> Result<SignInPlan, OAuthError> {
        let discovery = self.discover(target, redirect_base, headers).await?;
        // The scope is settled before a dynamic client is registered: the
        // registration names the scope the flow will ask for, and a provider
        // such as Fastmail refuses a registration that names none.
        let scope = negotiated_scope(
            choice.scopes.as_deref(),
            discovery.challenge_scope.as_deref(),
            &discovery.resource_scopes,
            &discovery.server_scopes,
        );
        let (client_id, client_secret, auth_method) = match choice.client_id.as_deref() {
            Some(client_id) => {
                let client_secret = if choice.auth_method.presents_secret() {
                    Some(choice.client_secret.clone().ok_or_else(|| {
                        protocol_error("the preconfigured OAuth client presents no client secret")
                    })?)
                } else {
                    None
                };
                (client_id.to_owned(), client_secret, choice.auth_method)
            }
            // Dynamic registration is preferred whenever the authorization
            // server publishes a registration endpoint: it keeps command line
            // loopback flows and anonymous Spaces working without a public
            // origin. A Client ID Metadata Document is the fallback when the
            // server advertises it and registers no clients (for example
            // `mcp.tldraw.com`).
            None if discovery.registration_endpoint.is_some() => {
                let registration_endpoint = discovery
                    .registration_endpoint
                    .clone()
                    .expect("the branch checked a registration endpoint");
                // A registration is reused only for the scope it was
                // registered with: a client registered for another scope may
                // not be allowed to ask for this one.
                let scope_key = scope.as_deref().unwrap_or_default();
                let client_id =
                    match self.cached_client(&discovery.issuer, &discovery.redirect_uri, scope_key)
                    {
                        Some(client_id) => client_id,
                        None => {
                            let client_id = self
                                .register(
                                    &registration_endpoint,
                                    &discovery.redirect_uri,
                                    scope.as_deref(),
                                )
                                .await?;
                            self.remember_client(
                                &discovery.issuer,
                                &discovery.redirect_uri,
                                scope_key,
                                &client_id,
                            );
                            client_id
                        }
                    };
                (client_id, None, OAuthTokenAuthMethod::None)
            }
            None => {
                if !discovery.client_id_metadata_document_supported {
                    return Err(protocol_error(
                        "the authorization server does not support dynamic registration or a client \
                         metadata document; configure an OAuth client or connect with a personal \
                         access token",
                    ));
                }
                let Some(origin) = choice
                    .client_metadata_origin
                    .as_deref()
                    .and_then(public_https_origin)
                else {
                    return Err(protocol_error(CLIENT_METADATA_ORIGIN_REQUIRED));
                };
                // The document the Space serves names the callback on that same
                // origin; a redirect base elsewhere would not match its
                // `redirect_uris`.
                let redirect_origin = reqwest::Url::parse(redirect_base)
                    .ok()
                    .map(|url| url.origin().ascii_serialization());
                if redirect_origin.as_deref() != Some(origin.as_str()) {
                    return Err(protocol_error(CLIENT_METADATA_ORIGIN_REQUIRED));
                }
                let client_id = client_metadata_document_url(&origin, &discovery.issuer);
                (client_id, None, OAuthTokenAuthMethod::None)
            }
        };

        let state = random_value();
        let code_verifier = random_value();
        let code_challenge = challenge_for(&code_verifier);
        let authorize_url = authorization_url(
            discovery.authorize_endpoint,
            &client_id,
            &discovery.redirect_uri,
            &state,
            &code_challenge,
            scope.as_deref(),
            choice.send_resource.then_some(target.resource.as_str()),
            &discovery.issuer,
        );

        Ok(SignInPlan {
            authorize_url,
            state,
            code_verifier,
            token_endpoint: discovery.token_endpoint,
            client_id,
            client_secret,
            auth_method,
            scope,
            send_resource: choice.send_resource,
            space_client: choice.space_client.clone(),
            client_source: choice.client_source,
            redirect_uri: discovery.redirect_uri,
            resource: target.resource.clone(),
            issuer: discovery.issuer,
            iss_required: discovery.iss_required,
        })
    }

    /// Discovers one MCP server's authorization surface: who speaks for it,
    /// where its endpoints are, and the issuer-bound redirect URI a client
    /// registers.
    async fn discover(
        &self,
        target: &Target,
        redirect_base: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<Discovery, OAuthError> {
        let challenge = self.initialize(&target.url, headers).await?;
        // A server may answer an unauthenticated handshake and still require a
        // bearer for its tools (Google's Gmail MCP answers 200 to `initialize`).
        // The published protected resource metadata is then the only OAuth
        // advertisement, so discovery falls back to the standard well-known
        // address instead of requiring a 401 challenge.
        let protected = match &challenge {
            // A challenge-named metadata address is authoritative: an answer
            // that is missing or wrong ends the discovery and is never retried
            // at another address.
            Some(challenge) if challenge.resource_metadata.is_some() => {
                let address = challenge
                    .resource_metadata
                    .clone()
                    .expect("the branch checked a challenge-named address");
                self.protected_resource_at(&address, target)
                    .await
                    .map_err(ProtectedResourceFailure::into_error)?
            }
            _ => {
                // RFC 9728 permits a server to publish only the origin-root
                // document. The path-scoped document is tried first; only a
                // definite 404 at that address falls back to the root
                // document, so a server error, timeout, policy refusal, or a
                // document for another resource keeps its own error instead of
                // being masked by a second request.
                let addresses = protected_resource_metadata_urls(&target.url)?;
                match protected_resource_with_root_fallback(&addresses, |address| {
                    let address = address.clone();
                    async move { self.protected_resource_at(&address, target).await }
                })
                .await
                {
                    Ok(protected) => protected,
                    Err(failure) => {
                        return Err(no_authorization_server(failure, challenge.as_ref()));
                    }
                }
            }
        };

        let issuer_text = protected
            .get("authorization_servers")
            .and_then(Value::as_array)
            .and_then(|servers| servers.first())
            .and_then(Value::as_str)
            .ok_or_else(|| {
                protocol_error("the protected resource metadata names no authorization server")
            })?;
        let issuer = reqwest::Url::parse(issuer_text)
            .map_err(|_| protocol_error("the authorization server address is not valid"))?;
        require_identifier(&issuer, "the authorization server address", &self.security)?;

        let metadata = self
            .authorization_server_metadata(&issuer, issuer_text)
            .await?;
        let authorization_endpoint = endpoint(&metadata, "authorization_endpoint", &self.security)?;
        let token_endpoint = endpoint(&metadata, "token_endpoint", &self.security)?;
        if !advertises_s256(&metadata) {
            return Err(protocol_error(
                "the authorization server does not advertise PKCE S256",
            ));
        }
        // RFC 9207: the metadata says whether every authorization response
        // carries `iss`. The plan carries the requirement to the callback
        // layers, which enforce it; a document that names another type for the
        // field is not read.
        let iss_required = authorization_response_iss_parameter_supported(&metadata)?;
        let registration_endpoint = registration_endpoint(&metadata, &self.security)?;
        let client_id_metadata_document_supported = advertises_client_metadata_documents(&metadata);
        // Bind the redirect to the issuer before any client registration: the
        // redirect URI is issuer-specific, so a registration for another
        // issuer's callback can never receive this flow's authorization
        // response.
        // The authorization server's own metadata names the canonical issuer.
        // The protected resource metadata may differ only by the one trailing
        // slash Google publishes, and every redirect, state key, and callback
        // comparison uses the canonical value from here on.
        let canonical_issuer = metadata
            .get("issuer")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol_error("the authorization server metadata names no issuer"))?
            .to_owned();
        let redirect_uri = redirect_uri_for(redirect_base, &canonical_issuer);

        Ok(Discovery {
            authorize_endpoint: authorization_endpoint,
            token_endpoint,
            registration_endpoint,
            client_id_metadata_document_supported,
            issuer: canonical_issuer,
            redirect_uri,
            iss_required,
            challenge_scope: challenge
                .and_then(|challenge| challenge.scope)
                .filter(|scope| !scope.is_empty()),
            resource_scopes: advertised_scopes(&protected),
            server_scopes: advertised_scopes(&metadata),
        })
    }

    /// Exchanges one code for the tokens the plan's flow was for.
    async fn finish_flow(
        &self,
        plan: &SignInPlan,
        code: &str,
    ) -> Result<OAuthTokenResponse, OAuthError> {
        if code.is_empty() {
            return Err(protocol_error("no authorization code was given"));
        }
        require_secure_url(&plan.token_endpoint, "the token endpoint", &self.security)?;

        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", plan.code_verifier.as_str()),
            ("redirect_uri", plan.redirect_uri.as_str()),
        ];
        let basic = client_authentication(
            &mut form,
            &plan.client_id,
            plan.client_secret.as_deref(),
            plan.auth_method,
        )?;
        if plan.send_resource {
            form.push(("resource", plan.resource.as_str()));
        }
        self.send_token_request(plan.token_endpoint.clone(), &form, basic)
            .await
    }

    /// Refreshes one stored credential with the client secret its slot or the
    /// deployment holds.
    ///
    /// The form repeats the exchange the sign-in used: the same resource (when
    /// the credential was issued for one) and the same client authentication.
    /// The token endpoint's transport rule is checked again, so a credential
    /// written under a looser policy cannot reach an address this deployment
    /// now refuses.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Unreachable`] when the endpoint cannot be reached
    /// in time, [`OAuthError::Refused`] when it answers with an OAuth error,
    /// and [`OAuthError::Protocol`] when the answer does not fit the token
    /// response rules.
    pub async fn refresh(
        &self,
        request: RefreshRequest<'_>,
        client_secret: Option<&str>,
    ) -> Result<OAuthTokenResponse, OAuthError> {
        let Some(refresh_token) = request.refresh_token else {
            return Err(protocol_error("the credential holds no refresh token"));
        };
        let token_endpoint = reqwest::Url::parse(request.token_endpoint)
            .map_err(|_| protocol_error("the token endpoint is not valid"))?;
        require_secure_url(&token_endpoint, "the token endpoint", &self.security)?;

        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ];
        // A provider that rejected the RFC 8707 parameter at sign-in would
        // reject it at refresh too.
        if request.send_resource {
            form.push(("resource", request.resource));
        }
        let basic = client_authentication(
            &mut form,
            request.client_id,
            client_secret,
            request.auth_method,
        )?;
        match tokio::time::timeout(
            STEP_TIMEOUT,
            self.send_token_request(token_endpoint, &form, basic),
        )
        .await
        {
            Ok(answer) => answer,
            Err(_) => Err(unreachable_error(
                "the token request did not finish in time",
            )),
        }
    }

    /// Posts the uncleared `initialize` request and reads the challenge it
    /// earns.
    ///
    /// The package's fixed headers travel with the request, filtered by
    /// [`configured_headers`]. The answer may name the protected resource
    /// metadata address and the scope to ask for; a challenge that names no
    /// address leaves the RFC 9728 well-known address to be derived from the
    /// MCP server URL instead.
    async fn initialize(
        &self,
        url: &reqwest::Url,
        headers: &BTreeMap<String, String>,
    ) -> Result<Option<Challenge>, OAuthError> {
        let message = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "neha",
                    "version": "1",
                },
            },
        });
        let response = self
            .http()
            .post(url.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .headers(configured_headers(headers))
            .json(&message)
            .send()
            .await
            .map_err(|error| map_request_error(&error, "the MCP server"))?;
        let status = response.status();
        if status.is_success() {
            return Ok(None);
        }
        if status != reqwest::StatusCode::UNAUTHORIZED {
            return Err(protocol_error(format!(
                "the MCP server did not answer with 401 Unauthorized (HTTP {})",
                status.as_u16()
            )));
        }

        // A header may carry several challenges: the bearer one is the one
        // this flow reads, whatever scheme precedes it.
        let challenge = response
            .headers()
            .get_all(WWW_AUTHENTICATE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(bearer_challenge)
            .unwrap_or_default();
        let BearerChallenge {
            resource_metadata,
            scope,
        } = challenge;
        let Some(address) = resource_metadata else {
            return Ok(Some(Challenge {
                resource_metadata: None,
                scope,
            }));
        };
        let address = reqwest::Url::parse(&address)
            .map_err(|_| protocol_error("the protected resource metadata address is not valid"))?;
        require_secure_url(
            &address,
            "the protected resource metadata address",
            &self.security,
        )?;
        Ok(Some(Challenge {
            resource_metadata: Some(address),
            scope,
        }))
    }

    /// Fetches one JSON metadata document without following a redirect.
    async fn metadata(&self, url: &reqwest::Url, what: &str) -> Result<Value, OAuthError> {
        match self.metadata_document(url, what).await? {
            Some(document) => Ok(document),
            None => Err(protocol_error(format!("{what} answered with HTTP 404"))),
        }
    }

    /// Fetches one JSON metadata document, answering `None` only when the
    /// server definitely answered `404 Not Found`.
    async fn metadata_document(
        &self,
        url: &reqwest::Url,
        what: &str,
    ) -> Result<Option<Value>, OAuthError> {
        require_secure_url(url, what, &self.security)?;
        let answer = tokio::time::timeout(METADATA_TIMEOUT, async {
            let response = self
                .http()
                .get(url.clone())
                .send()
                .await
                .map_err(|error| map_request_error(&error, what))?;
            let status = response.status();
            // A 404 is the definite absence of a document whatever body it
            // carries, so its body is not read.
            let body = if status == reqwest::StatusCode::NOT_FOUND {
                None
            } else {
                Some(read_body(response).await?)
            };
            Ok::<_, OAuthError>((status, body))
        })
        .await;
        let (status, body) = match answer {
            Ok(answer) => answer?,
            Err(_) => return Err(unreachable_error(format!("{what} did not answer in time"))),
        };
        let Some(body) = body else {
            return Ok(None);
        };
        if !status.is_success() {
            return Err(protocol_error(format!(
                "{what} answered with HTTP {}",
                status.as_u16()
            )));
        }
        serde_json::from_slice(&body)
            .map(Some)
            .map_err(|_| protocol_error(format!("{what} is not valid JSON")))
    }

    /// Fetches one protected resource metadata document and requires it to
    /// describe this MCP server and name at least one authorization server.
    async fn protected_resource_at(
        &self,
        url: &reqwest::Url,
        target: &Target,
    ) -> Result<Value, ProtectedResourceFailure> {
        let protected = self
            .metadata_document(url, "the protected resource metadata")
            .await
            .map_err(ProtectedResourceFailure::Failed)?;
        let protected = protected.ok_or_else(|| {
            ProtectedResourceFailure::NotFound(protocol_error(
                "the protected resource metadata answered with HTTP 404",
            ))
        })?;
        let resource = protected
            .get("resource")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ProtectedResourceFailure::Failed(protocol_error(
                    "the protected resource metadata names no resource",
                ))
            })?;
        if resource != target.resource {
            return Err(ProtectedResourceFailure::Failed(protocol_error(
                "the protected resource metadata names another resource",
            )));
        }
        if !protected
            .get("authorization_servers")
            .and_then(Value::as_array)
            .is_some_and(|servers| !servers.is_empty())
        {
            return Err(ProtectedResourceFailure::Failed(protocol_error(
                "the protected resource metadata names no authorization server",
            )));
        }

        Ok(protected)
    }

    /// Registers one public client for the redirect URI and the scope the flow
    /// asks for.
    ///
    /// The scope is part of the request: a provider may refuse a registration
    /// that names none, and the registered client is then bound to the scope the
    /// authorization request carries.
    async fn register(
        &self,
        endpoint: &reqwest::Url,
        redirect_uri: &str,
        scope: Option<&str>,
    ) -> Result<String, OAuthError> {
        require_secure_url(endpoint, "the client registration endpoint", &self.security)?;
        let mut request = json!({
            "redirect_uris": [redirect_uri],
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "client_name": "Neha",
        });
        if let Some(scope) = scope.filter(|scope| !scope.is_empty()) {
            request["scope"] = Value::String(scope.to_owned());
        }
        let response = self
            .http()
            .post(endpoint.clone())
            .json(&request)
            .send()
            .await
            .map_err(|error| map_request_error(&error, "the client registration endpoint"))?;
        let status = response.status();
        let body = read_body(response).await?;
        if !status.is_success() {
            return Err(protocol_error(format!(
                "the client registration answered with HTTP {}",
                status.as_u16()
            )));
        }
        let answer: Value = serde_json::from_slice(&body)
            .map_err(|_| protocol_error("the client registration is not valid JSON"))?;
        let client_id = answer
            .get("client_id")
            .and_then(Value::as_str)
            .filter(|client_id| !client_id.is_empty())
            .ok_or_else(|| protocol_error("the authorization server registered no client id"))?;
        // The answer must describe the public client this flow registered:
        // the exact redirect URI it will return to, no client authentication,
        // and no secret. Anything else is a client this flow cannot use.
        let redirect_matches = answer
            .get("redirect_uris")
            .and_then(Value::as_array)
            .is_some_and(|uris| uris.iter().any(|uri| uri.as_str() == Some(redirect_uri)));
        if !redirect_matches {
            return Err(protocol_error(
                "the client registration does not name the redirect URI it was given",
            ));
        }
        if let Some(method) = answer.get("token_endpoint_auth_method")
            && method.as_str() != Some("none")
        {
            return Err(protocol_error(
                "the authorization server registered a client that authenticates another way",
            ));
        }
        // A public client keeps no secret; an answer that names one describes
        // a credential this flow cannot carry.
        let has_secret = answer
            .get("client_secret")
            .and_then(Value::as_str)
            .is_some_and(|secret| !secret.is_empty());
        if has_secret {
            return Err(protocol_error(
                "the authorization server registered a confidential client, which needs a client secret",
            ));
        }

        Ok(client_id.to_owned())
    }

    /// Posts one form to a token endpoint and reads its structured answer.
    ///
    /// The request asks for a JSON answer because some providers, GitHub among
    /// them, answer form-encoded by default. An OAuth error body is a refusal
    /// whether the provider sends it with a client-error status or with HTTP
    /// 200.
    ///
    /// Only a client error is a refusal the authorization server stated. A
    /// server error is temporary, and the answer says so, because a refresh may
    /// then fall back to a token it knows is still valid.
    async fn send_token_request(
        &self,
        endpoint: reqwest::Url,
        form: &[(&str, &str)],
        basic: Option<(&str, &str)>,
    ) -> Result<OAuthTokenResponse, OAuthError> {
        let mut request = self
            .http()
            .post(endpoint)
            .header(ACCEPT, "application/json")
            .form(form);
        if let Some((client_id, secret)) = basic {
            request = request.header(AUTHORIZATION, basic_authorization(client_id, secret)?);
        }
        let response = request
            .send()
            .await
            .map_err(|error| map_request_error(&error, "the authorization server"))?;
        let status = response.status();
        let body = read_body(response).await?;
        let answer: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);

        if status.is_server_error() {
            return Err(unreachable_error(
                "the authorization server could not complete the token request",
            ));
        }
        if !status.is_success() {
            if !status.is_client_error() {
                return Err(protocol_error(
                    "the token endpoint answered with an unexpected status",
                ));
            }
            let code = answer
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(refused_error(code));
        }

        if let Some(code) = answer
            .get("error")
            .and_then(Value::as_str)
            .filter(|code| !code.is_empty())
        {
            return Err(refused_error(code));
        }
        token_response(&answer)
    }

    /// Fetches authorization server metadata, falling back to the OpenID
    /// Connect configuration only when the RFC 8414 document was not obtained.
    ///
    /// A document the RFC 8414 address published is the answer: when it names
    /// another `issuer`, the sign-in ends instead of asking a second address,
    /// because the issuer check is what binds the metadata to the authorization
    /// server (RFC 8414 section 3.3).
    async fn authorization_server_metadata(
        &self,
        issuer: &reqwest::Url,
        issuer_text: &str,
    ) -> Result<Value, OAuthError> {
        let rfc8414 = metadata_url(issuer, "/.well-known/oauth-authorization-server")?;
        match self
            .metadata(&rfc8414, "the authorization server metadata")
            .await
        {
            Ok(metadata) => {
                validate_issuer(&metadata, issuer_text)?;
                Ok(metadata)
            }
            Err(_) => {
                let openid = openid_configuration_url(issuer)?;
                let metadata = self
                    .metadata(&openid, "the authorization server metadata")
                    .await?;
                validate_issuer(&metadata, issuer_text)?;
                Ok(metadata)
            }
        }
    }

    /// Returns the public client registered for one issuer, redirect URI, and
    /// scope.
    fn cached_client(&self, issuer: &str, redirect_uri: &str, scope_key: &str) -> Option<String> {
        let registrations = self
            .registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registrations.get(issuer, redirect_uri, scope_key)
    }

    /// Keeps the public client one issuer registered for a redirect URI and
    /// scope.
    fn remember_client(&self, issuer: &str, redirect_uri: &str, scope_key: &str, client_id: &str) {
        let mut registrations = self
            .registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registrations.insert(issuer, redirect_uri, scope_key, client_id);
    }
}

impl Default for OAuthClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Builds the OAuth pool under one deployment's egress policy.
pub fn build_http_client(security: &SecurityPolicy) -> reqwest::Client {
    let builder = reqwest::Client::builder()
        // A redirect could leave the address rule behind; a server answers
        // where it was asked.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(METADATA_TIMEOUT)
        .timeout(STEP_TIMEOUT);
    apply_outbound_policy(builder, security, false)
        .and_then(reqwest::ClientBuilder::build)
        .expect("the OAuth HTTP client could not be built")
}

fn map_request_error(error: &reqwest::Error, what: &str) -> OAuthError {
    if find_policy_error(error).is_some() {
        unreachable_error(format!(
            "{what} address is not allowed by the deployment's outbound policy"
        ))
    } else {
        unreachable_error(format!("{what} could not be reached"))
    }
}

/// An OAuth sign-in failed.
///
/// Every message is locally defined: it names no token, verifier, state,
/// authorization code, or URL carrying a query or user information. A refusal
/// may quote one known OAuth error code; the
/// authorization server's own error text never enters a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OAuthError {
    /// A server could not be reached, or did not answer in time.
    Unreachable(String),
    /// A server's answer did not meet the OAuth rules.
    Protocol(String),
    /// The token endpoint answered with an OAuth error code.
    Refused(String),
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(message) | Self::Protocol(message) => formatter.write_str(message),
            // The refusal's payload comes from the authorization server, so
            // only a code from the fixed list is ever interpolated; every other
            // value (including a provider's own text) keeps the plain message.
            Self::Refused(code) if KNOWN_REFUSALS.contains(&code.as_str()) => write!(
                formatter,
                "the authorization server refused the token request ({code})"
            ),
            Self::Refused(_) => {
                formatter.write_str("the authorization server refused the token request")
            }
        }
    }
}

impl std::error::Error for OAuthError {}

/// One MCP server's address and the resource identifier its sign-in uses.
struct Target {
    /// Where the uncleared `initialize` request is sent.
    url: reqwest::Url,
    /// The canonical resource identifier: scheme, host, port, and path, with no
    /// query, fragment, user information, or trailing slash the caller did not
    /// write.
    resource: String,
}

impl Target {
    /// Parses the MCP server URL, refusing one outside the transport rule.
    fn parse(mcp_url: &str, security: &SecurityPolicy) -> Result<Self, OAuthError> {
        let text = mcp_url.trim();
        let url = reqwest::Url::parse(text)
            .map_err(|_| protocol_error("the MCP server URL is not valid"))?;
        require_secure_url(&url, "the MCP server URL", security)?;
        let resource = canonical_identifier(text, &url);

        Ok(Self { url, resource })
    }
}

/// The canonical text of one URL: lowercase scheme and host, no default port,
/// and no trailing slash the caller did not write.
pub(crate) fn canonical_identifier(text: &str, url: &reqwest::Url) -> String {
    let mut canonical = format!("{}://{}", url.scheme(), url.host_str().unwrap_or_default());
    if let Some(port) = url.port() {
        canonical.push(':');
        canonical.push_str(&port.to_string());
    }
    if url.path() != "/" {
        canonical.push_str(url.path());
    } else if wrote_path(text) {
        canonical.push('/');
    }

    canonical
}

/// Whether the URL wrote a path component after its authority.
fn wrote_path(text: &str) -> bool {
    text.split_once("://").is_some_and(|(_, rest)| {
        rest.find(['/', '?', '#'])
            .is_some_and(|index| rest[index..].starts_with('/'))
    })
}

/// The RFC 9728 metadata URL for one resource.
pub(crate) fn protected_resource_metadata_url(
    resource: &reqwest::Url,
) -> Result<reqwest::Url, OAuthError> {
    let mut base = resource.clone();
    base.set_query(None);
    base.set_fragment(None);
    let path = base.path();
    let path = if path == "/" { "" } else { path };
    base.join(&format!("/.well-known/oauth-protected-resource{path}"))
        .map_err(|_| protocol_error("the protected resource metadata address is not valid"))
}

/// The RFC 9728 metadata addresses for one MCP server, in the order discovery
/// tries them: the path-scoped document, then the origin-root document when it
/// is another address.
///
/// RFC 9728 lets a server publish its metadata either under the path of the
/// resource or at the origin root; a server that publishes only the root
/// document is discovered through the second address. A resource at the origin
/// root has one address, so it is fetched once. The second address is tried
/// only when the first answers `404 Not Found`.
pub(crate) fn protected_resource_metadata_urls(
    resource: &reqwest::Url,
) -> Result<Vec<reqwest::Url>, OAuthError> {
    let path = protected_resource_metadata_url(resource)?;
    let mut addresses = vec![path.clone()];
    let mut origin = resource.clone();
    origin.set_query(None);
    origin.set_fragment(None);
    origin.set_path("/");
    let root = origin
        .join("/.well-known/oauth-protected-resource")
        .map_err(|_| protocol_error("the protected resource metadata address is not valid"))?;
    if root != path {
        addresses.push(root);
    }

    Ok(addresses)
}

/// One metadata address's answer, as far as the RFC 9728 root fallback cares.
enum Advertisement {
    /// The document named at least one authorization server for the resource.
    Found,
    /// The address definitely answered `404 Not Found`.
    NotFound,
    /// Every other answer: a transport or policy failure, another status, or a
    /// document that does not describe this resource.
    Absent,
}

/// Why one protected resource metadata address did not yield a usable
/// document.
#[derive(Clone, Debug)]
enum ProtectedResourceFailure {
    /// The address definitely answered `404 Not Found`.
    NotFound(OAuthError),
    /// Every other failure: transport, timeout, policy, a non-404 status, or a
    /// document that does not describe the server.
    Failed(OAuthError),
}

impl ProtectedResourceFailure {
    fn into_error(self) -> OAuthError {
        match self {
            Self::NotFound(error) | Self::Failed(error) => error,
        }
    }
}

/// Looks up one server's protected resource metadata, trying the origin-root
/// address only after a definite `404 Not Found` at the path-scoped address.
///
/// Every other failure is returned as it was, so a timeout, policy refusal,
/// server error, or document for another resource is never masked by a second
/// request.
async fn protected_resource_with_root_fallback<F, Fut>(
    addresses: &[reqwest::Url],
    mut fetch: F,
) -> Result<Value, ProtectedResourceFailure>
where
    F: FnMut(&reqwest::Url) -> Fut,
    Fut: std::future::Future<Output = Result<Value, ProtectedResourceFailure>>,
{
    let Some((path_address, rest)) = addresses.split_first() else {
        return Err(ProtectedResourceFailure::Failed(protocol_error(
            "the MCP server has no protected resource metadata address",
        )));
    };
    match fetch(path_address).await {
        Ok(protected) => Ok(protected),
        Err(failure @ ProtectedResourceFailure::NotFound(_)) => match rest.first() {
            Some(root_address) => fetch(root_address).await,
            None => Err(failure),
        },
        Err(failure) => Err(failure),
    }
}

/// The error a failed derived-metadata discovery reports.
///
/// With no challenge the MCP server merely answered an anonymous handshake: an
/// absent metadata document means it advertises no authorization server at all,
/// and the private address stays out of the answer. Every other failure — a
/// timeout, policy refusal, server error, or a document that does not describe
/// the server — keeps its own error and kind.
fn no_authorization_server(
    failure: ProtectedResourceFailure,
    challenge: Option<&Challenge>,
) -> OAuthError {
    match (failure, challenge) {
        (ProtectedResourceFailure::NotFound(_), None) => {
            protocol_error("the MCP server advertises no authorization server")
        }
        (failure, _) => failure.into_error(),
    }
}

/// The `client_id` URL of one issuer's Client ID Metadata Document at one Space
/// origin.
///
/// The URL is public and deterministic: the origin serving the document, the
/// fixed metadata path, and the issuer's public key. It carries no query and no
/// secret.
#[must_use]
pub fn client_metadata_document_url(origin: &str, issuer: &str) -> String {
    format!(
        "{}{CLIENT_METADATA_PATH}/{}.json",
        origin.trim_end_matches('/'),
        issuer_key(issuer)
    )
}

/// The public HTTPS origin one Space serves Client ID Metadata Documents at.
///
/// An authorization server fetches the document from the client's public
/// address, so only an HTTPS origin that is neither loopback nor a literal
/// private address can be one. Returns the canonical origin: lowercase scheme
/// and host, no default port, and no trailing slash. A hostname that resolves to
/// a private address cannot be detected here; the deployment owns that
/// resolution.
#[must_use]
pub fn public_https_origin(text: &str) -> Option<String> {
    let url = reqwest::Url::parse(text.trim()).ok()?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return None;
    }
    let host = url.host_str()?;
    if !host_is_public(host) {
        return None;
    }

    Some(url.origin().ascii_serialization())
}

/// Whether a URL host names a public internet address rather than the local
/// machine or a private network.
fn host_is_public(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if let Ok(address) = lower.parse::<std::net::IpAddr>() {
        return public_address(address);
    }
    // A public host is a valid multi-label public DNS name: a single label,
    // `localhost`, `.local`, and `.internal` names are local-only.
    crate::host_suffix::valid_domain(&lower)
}

/// Whether one authorization server's metadata advertises Client ID Metadata
/// Documents.
///
/// The field is optional and defaults to false. Only a JSON boolean `true`
/// enables the capability: a missing field or a value of another type is not an
/// advertisement, so a server that publishes a malformed optional field keeps
/// its other client options.
fn advertises_client_metadata_documents(metadata: &Value) -> bool {
    metadata
        .get("client_id_metadata_document_supported")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The RFC 8414 metadata URL for one issuer: the well-known suffix sits between
/// the host and the issuer's path, whose terminating slash is removed first.
fn metadata_url(issuer: &reqwest::Url, suffix: &str) -> Result<reqwest::Url, OAuthError> {
    let mut base = issuer.clone();
    base.set_query(None);
    base.set_fragment(None);
    let path = base.path().trim_end_matches('/');
    base.join(&format!("{suffix}{path}"))
        .map_err(|_| protocol_error("the authorization server metadata address is not valid"))
}

/// The OpenID Connect configuration URL: the well-known suffix follows the
/// issuer's path.
fn openid_configuration_url(issuer: &reqwest::Url) -> Result<reqwest::Url, OAuthError> {
    let mut base = issuer.clone();
    base.set_query(None);
    base.set_fragment(None);
    let path = base.path().trim_end_matches('/');
    base.join(&format!("{path}/.well-known/openid-configuration"))
        .map_err(|_| protocol_error("the OpenID configuration address is not valid"))
}

/// Whether the address is one the sign-in may call: HTTPS anywhere, or HTTP on
/// a loopback address, with no user information.
fn secure(url: &reqwest::Url) -> bool {
    let transport = match url.scheme() {
        "https" => url.has_host(),
        "http" => url_is_loopback(url),
        _ => false,
    };

    transport && url.username().is_empty() && url.password().is_none()
}

/// Whether one fetched address meets the transport rule.
fn require_secure_url(
    url: &reqwest::Url,
    what: &str,
    security: &SecurityPolicy,
) -> Result<(), OAuthError> {
    // reqwest connects an IP literal without calling the DNS resolver, so the
    // literal itself must pass the deployment's address policy.
    if secure(url) && endpoint_is_allowed(security, url.host_str().unwrap_or_default(), false) {
        return Ok(());
    }

    Err(protocol_error(format!(
        "{what} must be an https:// address, or http:// on a loopback address, with no credentials"
    )))
}

/// Whether one identifier meets the transport rule and carries no query or
/// fragment.
fn require_identifier(
    url: &reqwest::Url,
    what: &str,
    security: &SecurityPolicy,
) -> Result<(), OAuthError> {
    require_secure_url(url, what, security)?;
    if url.query().is_some() || url.fragment().is_some() {
        return Err(protocol_error(format!(
            "{what} must carry no query or fragment"
        )));
    }

    Ok(())
}

/// One required endpoint of the authorization server metadata.
fn endpoint(
    metadata: &Value,
    field: &str,
    security: &SecurityPolicy,
) -> Result<reqwest::Url, OAuthError> {
    let text = metadata.get(field).and_then(Value::as_str).ok_or_else(|| {
        protocol_error(format!(
            "the authorization server metadata names no `{field}`"
        ))
    })?;
    let url = reqwest::Url::parse(text).map_err(|_| {
        protocol_error(format!(
            "the authorization server metadata's `{field}` is not valid"
        ))
    })?;
    require_secure_url(&url, &format!("the `{field}`"), security)?;

    Ok(url)
}

/// The optional client registration endpoint of the authorization server
/// metadata.
fn registration_endpoint(
    metadata: &Value,
    security: &SecurityPolicy,
) -> Result<Option<reqwest::Url>, OAuthError> {
    let Some(value) = metadata.get("registration_endpoint") else {
        return Ok(None);
    };
    let text = value.as_str().ok_or_else(|| {
        protocol_error("the authorization server metadata's `registration_endpoint` is not text")
    })?;
    let url = reqwest::Url::parse(text).map_err(|_| {
        protocol_error("the authorization server metadata's `registration_endpoint` is not valid")
    })?;
    require_secure_url(&url, "the `registration_endpoint`", security)?;

    Ok(Some(url))
}

/// Whether the authorization server advertises PKCE S256.
fn advertises_s256(metadata: &Value) -> bool {
    metadata
        .get("code_challenge_methods_supported")
        .and_then(Value::as_array)
        .is_some_and(|methods| methods.iter().any(|method| method.as_str() == Some("S256")))
}

/// Whether the authorization server's metadata requires the RFC 9207 `iss`
/// parameter.
///
/// RFC 8414 defines `authorization_response_iss_parameter_supported` as an
/// optional boolean that defaults to `false`. A present value of another type
/// is not a document this client reads: the requirement can only be required or
/// not, so a closed validation refuses the answer instead of guessing.
fn authorization_response_iss_parameter_supported(metadata: &Value) -> Result<bool, OAuthError> {
    match metadata.get("authorization_response_iss_parameter_supported") {
        None => Ok(false),
        Some(Value::Bool(supported)) => Ok(*supported),
        Some(_) => Err(protocol_error(
            "the authorization server metadata's `authorization_response_iss_parameter_supported` is not a boolean",
        )),
    }
}

/// The scope names one metadata document advertises, in order, once each.
fn advertised_scopes(metadata: &Value) -> Vec<String> {
    let Some(scopes) = metadata.get("scopes_supported").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for scope in scopes.iter().filter_map(Value::as_str) {
        let scope = scope.trim();
        if !scope.is_empty() && seen.insert(scope.to_owned()) {
            names.push(scope.to_owned());
        }
    }

    names
}

/// The scope one authorization request asks for.
///
/// A preconfigured client's scope wins over the MCP server's challenge, which
/// wins over the protected resource metadata's list. An authorization server
/// that supports `offline_access` is asked for it so a refresh token is issued;
/// every token appears once, space-joined.
fn negotiated_scope(
    choice: Option<&str>,
    challenge: Option<&str>,
    resource: &[String],
    server: &[String],
) -> Option<String> {
    let base = choice
        .filter(|scope| !scope.trim().is_empty())
        .or_else(|| challenge.filter(|scope| !scope.trim().is_empty()))
        .map(str::to_owned)
        .or_else(|| (!resource.is_empty()).then(|| resource.join(" ")));
    let mut tokens: Vec<String> = Vec::new();
    if let Some(base) = &base {
        for token in base.split_whitespace() {
            if !tokens.iter().any(|seen| seen == token) {
                tokens.push(token.to_owned());
            }
        }
    }
    if server.iter().any(|scope| scope == "offline_access")
        && !tokens.iter().any(|token| token == "offline_access")
    {
        tokens.push("offline_access".to_owned());
    }

    (!tokens.is_empty()).then(|| tokens.join(" "))
}

/// Whether one issuer belongs to Google's authorization servers.
///
/// Google issues a refresh token only when the offline flow is asked for, and
/// its issuer is the signal the metadata gives. The comparison is a host
/// suffix, so `notgoogle.com` is not Google.
fn is_google_authorization_server(issuer: &str) -> bool {
    reqwest::Url::parse(issuer)
        .ok()
        .and_then(|issuer| issuer.host_str().map(str::to_owned))
        .is_some_and(|host| host == "google.com" || host.ends_with(".google.com"))
}

/// Adds one client's authentication to a token form.
///
/// A public client names its `client_id` in the form. A confidential client
/// sends the secret in the HTTP Basic header, which the caller builds, or in
/// the form body.
fn client_authentication<'a>(
    form: &mut Vec<(&'a str, &'a str)>,
    client_id: &'a str,
    client_secret: Option<&'a str>,
    auth_method: OAuthTokenAuthMethod,
) -> Result<Option<(&'a str, &'a str)>, OAuthError> {
    match auth_method {
        OAuthTokenAuthMethod::None => {
            form.push(("client_id", client_id));
            Ok(None)
        }
        OAuthTokenAuthMethod::ClientSecretBasic => {
            let secret = client_secret.ok_or_else(|| {
                protocol_error("the confidential OAuth client presents no client secret")
            })?;
            Ok(Some((client_id, secret)))
        }
        OAuthTokenAuthMethod::ClientSecretPost => {
            let secret = client_secret.ok_or_else(|| {
                protocol_error("the confidential OAuth client presents no client secret")
            })?;
            form.push(("client_id", client_id));
            form.push(("client_secret", secret));
            Ok(None)
        }
    }
}

/// Builds the HTTP Basic header one confidential client presents.
///
/// RFC 6749 section 2.3.1 form-urlencodes the client identifier and the secret
/// before they are joined and base64-encoded, so a credential carrying form
/// metacharacters authenticates as the value the authorization server issued.
fn basic_authorization(client_id: &str, secret: &str) -> Result<HeaderValue, OAuthError> {
    let credentials = format!("{}:{}", form_component(client_id), form_component(secret));
    HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(credentials)))
        .map_err(|_| protocol_error("the OAuth client credentials cannot be sent"))
}

/// Encodes one credential the way an `application/x-www-form-urlencoded`
/// payload does: alphanumerics and `*-._` stay, a space becomes `+`, and every
/// other byte becomes uppercase `%XX`.
fn form_component(value: &str) -> String {
    /// The uppercase hexadecimal digits a percent escape is written with.
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'*' | b'-' | b'.' | b'_') {
            encoded.push(char::from(byte));
        } else if byte == b' ' {
            encoded.push('+');
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }

    encoded
}

/// The structured tokens one token answer names.
fn token_response(answer: &Value) -> Result<OAuthTokenResponse, OAuthError> {
    let token_type = answer
        .get("token_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !token_type.eq_ignore_ascii_case("bearer") {
        return Err(protocol_error(
            "the authorization server did not return a bearer token",
        ));
    }
    let access_token = answer
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| protocol_error("the authorization server did not return an access token"))?;
    let refresh_token = match answer.get("refresh_token") {
        None => None,
        Some(Value::String(token)) if token.is_empty() => None,
        Some(Value::String(token)) => Some(token.clone()),
        Some(_) => {
            return Err(protocol_error(
                "the authorization server's refresh token is not text",
            ));
        }
    };
    // A lifetime the client cannot read is not one it may guess at: the token
    // would be refreshed at the wrong time either way.
    let expires_in = match answer.get("expires_in") {
        None => None,
        Some(Value::Number(seconds)) => Some(
            seconds
                .as_i64()
                .filter(|seconds| *seconds >= 0)
                .ok_or_else(|| {
                    protocol_error(
                        "the authorization server's token lifetime is not a number of seconds",
                    )
                })?,
        ),
        Some(_) => {
            return Err(protocol_error(
                "the authorization server's token lifetime is not a number of seconds",
            ));
        }
    };
    let scope = match answer.get("scope") {
        None => None,
        Some(Value::String(scope)) if scope.trim().is_empty() => None,
        Some(Value::String(scope)) => Some(scope.clone()),
        Some(_) => {
            return Err(protocol_error(
                "the authorization server's granted scope is not text",
            ));
        }
    };

    Ok(OAuthTokenResponse {
        access_token: access_token.to_owned(),
        refresh_token,
        expires_in,
        scope,
    })
}

/// Whether one stored endpoint may be called under a deployment's transport
/// rule.
///
/// A credential written while a deployment admitted loopback endpoints is
/// re-checked before it is used again, so tightening the policy also stops an
/// old token from being refreshed against an address the policy now refuses.
pub fn endpoint_allowed(text: &str, security: &SecurityPolicy) -> bool {
    let Ok(url) = reqwest::Url::parse(text) else {
        return false;
    };
    require_secure_url(&url, "the token endpoint", security).is_ok()
}

/// The redirect URI one issuer's callback is served at.
///
/// The base's trailing slashes are trimmed so a base written with or without
/// one yields exactly one `/callback` segment, and the issuer key makes the
/// URI specific to the discovered issuer.
fn redirect_uri_for(redirect_base: &str, issuer: &str) -> String {
    format!(
        "{}/{}/callback",
        redirect_base.trim_end_matches('/'),
        issuer_key(issuer)
    )
}

/// Validates the redirect base the caller will serve the callback under.
///
/// The issuer-keyed callback path is appended to this base, so a base that is
/// not a URL, or that carries a query or fragment the appended path would
/// displace, is refused.
fn validate_redirect_base(redirect_base: &str) -> Result<(), OAuthError> {
    let url = reqwest::Url::parse(redirect_base)
        .map_err(|_| protocol_error("the redirect base is not valid"))?;
    if url.query().is_some() || url.fragment().is_some() {
        return Err(protocol_error(
            "the redirect base must carry no query or fragment",
        ));
    }

    Ok(())
}

/// A fresh `state` or PKCE verifier: 32 random bytes, base64url without
/// padding.
fn random_value() -> String {
    let mut bytes = [0_u8; RANDOM_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The S256 challenge of one PKCE verifier.
fn challenge_for(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Builds the authorization URL one flow opens.
///
/// The RFC 8707 `resource` travels only when the client opted in, the scope
/// only when one was settled, and a Google authorization server also gets the
/// offline flow parameters it needs to issue a refresh token.
#[allow(clippy::too_many_arguments)]
fn authorization_url(
    endpoint: reqwest::Url,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
    scope: Option<&str>,
    resource: Option<&str>,
    issuer: &str,
) -> reqwest::Url {
    let mut url = endpoint;
    {
        let mut parameters = url.query_pairs_mut();
        parameters.append_pair("response_type", "code");
        parameters.append_pair("client_id", client_id);
        parameters.append_pair("redirect_uri", redirect_uri);
        parameters.append_pair("state", state);
        parameters.append_pair("code_challenge", code_challenge);
        parameters.append_pair("code_challenge_method", "S256");
        if let Some(resource) = resource {
            parameters.append_pair("resource", resource);
        }
        if let Some(scope) = scope {
            parameters.append_pair("scope", scope);
        }
        // Google issues a refresh token only when the offline flow is asked
        // for explicitly.
        if is_google_authorization_server(issuer) {
            parameters.append_pair("access_type", "offline");
            parameters.append_pair("prompt", "consent");
        }
    }

    url
}

/// Reads one answer body, refusing to buffer more than [`MAX_ANSWER_BYTES`].
async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, OAuthError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| protocol_error("the answer could not be read"))?
    {
        if body.len().saturating_add(chunk.len()) > MAX_ANSWER_BYTES {
            return Err(protocol_error("the answer is too large"));
        }
        body.extend_from_slice(&chunk);
    }

    Ok(body)
}

/// One authorization server's discovered surface for a sign-in.
struct Discovery {
    /// The authorization endpoint the browser opens.
    authorize_endpoint: reqwest::Url,
    /// The token endpoint a code or refresh token is exchanged at.
    token_endpoint: reqwest::Url,
    /// The dynamic client registration endpoint, when one is published.
    registration_endpoint: Option<reqwest::Url>,
    /// Whether the authorization server accepts a Client ID Metadata Document.
    client_id_metadata_document_supported: bool,
    /// The validated issuer identifier.
    issuer: String,
    /// The issuer-bound redirect URI a client registers.
    redirect_uri: String,
    /// Whether the callback must carry the RFC 9207 `iss` parameter.
    iss_required: bool,
    /// The scope the MCP server's challenge named, when it named one.
    challenge_scope: Option<String>,
    /// The scopes the protected resource metadata names.
    resource_scopes: Vec<String>,
    /// The scopes the authorization server metadata names.
    server_scopes: Vec<String>,
}

/// What the MCP server's `initialize` challenge tells the sign-in.
#[derive(Debug, Default)]
struct Challenge {
    /// The protected resource metadata address, when the challenge named one.
    resource_metadata: Option<reqwest::Url>,
    /// The scope the challenge asks for, when it named one.
    scope: Option<String>,
}

/// What one `WWW-Authenticate` header value's bearer challenge asks for.
#[derive(Debug, Default)]
struct BearerChallenge {
    /// The protected resource metadata address the challenge names.
    resource_metadata: Option<String>,
    /// The scope the challenge asks for.
    scope: Option<String>,
}

/// One tokenized piece of a `WWW-Authenticate` header value.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    /// A bare token: a scheme, or a parameter's name or value.
    Token(String),
    /// A quoted-string value, with its escape pairs resolved.
    Quoted(String),
    /// The `=` between a parameter's name and its value.
    Equals,
    /// The comma between parameters or challenges.
    Comma,
}

/// Selects the first `Bearer` challenge in one header value.
///
/// A header value may carry several comma-separated challenges, and another
/// scheme may come first. Schemes and parameter names compare without regard to
/// case; a parameter is a token followed by `=`, so a token followed by
/// anything else starts the next challenge.
fn bearer_challenge(header: &str) -> Option<BearerChallenge> {
    let mut pieces = challenge_pieces(header).into_iter().peekable();
    loop {
        while matches!(pieces.peek(), Some(Piece::Comma)) {
            pieces.next();
        }
        let Some(Piece::Token(scheme)) = pieces.next() else {
            return None;
        };
        let bearer = scheme.eq_ignore_ascii_case("bearer");
        let mut challenge = BearerChallenge::default();
        loop {
            match pieces.next() {
                None => break,
                Some(Piece::Comma) => {
                    // Only a following token that is not a parameter's name (a
                    // token followed by `=`) begins another challenge.
                    let mut look = pieces.clone();
                    while matches!(look.peek(), Some(Piece::Comma)) {
                        look.next();
                    }
                    let new_challenge = match look.next() {
                        Some(Piece::Token(_)) => !matches!(look.next(), Some(Piece::Equals)),
                        Some(Piece::Quoted(_) | Piece::Equals | Piece::Comma) | None => false,
                    };
                    if new_challenge {
                        break;
                    }
                }
                Some(Piece::Token(name)) => {
                    if !matches!(pieces.peek(), Some(Piece::Equals)) {
                        // A bare token, such as a scheme's token68, names no
                        // parameter.
                        continue;
                    }
                    pieces.next();
                    let Some(Piece::Token(value) | Piece::Quoted(value)) = pieces.next() else {
                        break;
                    };
                    if !bearer {
                        continue;
                    }
                    if name.eq_ignore_ascii_case("resource_metadata") {
                        challenge.resource_metadata = Some(value);
                    } else if name.eq_ignore_ascii_case("scope") {
                        challenge.scope = Some(value);
                    }
                }
                Some(Piece::Quoted(_) | Piece::Equals) => {}
            }
        }
        if bearer {
            return Some(challenge);
        }
    }
}

/// Tokenizes one `WWW-Authenticate` header value.
fn challenge_pieces(header: &str) -> Vec<Piece> {
    let bytes = header.as_bytes();
    let mut pieces = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b' ' | b'\t' => index += 1,
            b',' => {
                pieces.push(Piece::Comma);
                index += 1;
            }
            b'=' => {
                pieces.push(Piece::Equals);
                index += 1;
            }
            b'"' => {
                index += 1;
                let mut value = String::new();
                while index < bytes.len() {
                    match bytes[index] {
                        b'\\' if index + 1 < bytes.len() => {
                            value.push(char::from(bytes[index + 1]));
                            index += 2;
                        }
                        b'"' => {
                            index += 1;
                            break;
                        }
                        byte => {
                            value.push(char::from(byte));
                            index += 1;
                        }
                    }
                }
                pieces.push(Piece::Quoted(value));
            }
            byte if is_token_byte(byte) => {
                let start = index;
                while index < bytes.len() && is_token_byte(bytes[index]) {
                    index += 1;
                }
                pieces.push(Piece::Token(header[start..index].to_owned()));
            }
            _ => index += 1,
        }
    }

    pieces
}

/// Whether one byte is an RFC 7230 token character.
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// The fixed headers a package configures for its MCP server, filtered by the
/// policy [`header_class`] applies.
///
/// Only a name the Space leaves unclassified is sent: a header the client owns
/// or the credential class covers is dropped, and a name or value that is not a
/// valid header is dropped too.
fn configured_headers(headers: &BTreeMap<String, String>) -> HeaderMap {
    let mut configured = HeaderMap::new();
    for (name, value) in headers {
        if header_class(name).is_some() {
            continue;
        }
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            configured.insert(name, value);
        }
    }

    configured
}

/// Requires one metadata document to name the issuer it was discovered for.
///
/// RFC 8414 section 3.3 compares the two values as strings. The only accepted
/// difference is the one trailing slash Google publishes between the protected
/// resource metadata and the authorization server metadata; every other byte
/// belongs to another authorization server.
fn validate_issuer(metadata: &Value, issuer: &str) -> Result<(), OAuthError> {
    let named = metadata
        .get("issuer")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("the authorization server metadata names no issuer"))?;
    if !same_issuer(named, issuer) {
        return Err(protocol_error(
            "the authorization server metadata names another issuer",
        ));
    }

    Ok(())
}

/// Whether two issuer identifiers name the same authorization server.
///
/// RFC 8414 compares the identifiers as strings, and a compliant server repeats
/// the exact issuer. Google publishes `https://accounts.google.com` while its
/// protected resource metadata names `https://accounts.google.com/`; one
/// appended slash on an origin-only identifier is the one accepted spelling
/// difference. A path, userinfo, query, fragment, port, case, or second slash
/// still names another server.
#[must_use]
pub(crate) fn same_issuer(one: &str, other: &str) -> bool {
    if one == other {
        return true;
    }
    // The only tolerated difference is one trailing slash appended to an
    // origin-only identifier, the spelling Google publishes. Every other byte
    // is identity: a path, userinfo, query, fragment, port, case, or second
    // slash makes another issuer.
    let (short, long) = if one.len() < other.len() {
        (one, other)
    } else {
        (other, one)
    };
    if short.ends_with('/')
        || long.len() != short.len() + 1
        || !long.starts_with(short)
        || !long.ends_with('/')
    {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(short) else {
        return false;
    };
    url.path() == "/"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
}

/// Builds the refusal of one token request, quoting only a known error code.
fn refused_error(code: &str) -> OAuthError {
    if KNOWN_REFUSALS.contains(&code) {
        OAuthError::Refused(code.to_owned())
    } else {
        OAuthError::Refused(String::new())
    }
}

/// Builds the fixed message of one protocol failure.
fn protocol_error(message: impl Into<String>) -> OAuthError {
    OAuthError::Protocol(message.into())
}

/// Builds the fixed message of one unreachable failure.
fn unreachable_error(message: impl Into<String>) -> OAuthError {
    OAuthError::Unreachable(message.into())
}

#[cfg(test)]
mod tests;
