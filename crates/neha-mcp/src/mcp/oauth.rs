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

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng as _;
use reqwest::header::{ACCEPT, HeaderMap, HeaderName, HeaderValue, WWW_AUTHENTICATE};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::SecurityPolicy;
use crate::net::{EgressResolver, destination_is_allowed};

use super::{PROTOCOL_VERSION, header_class};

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
    /// The public client registered for this flow.
    pub client_id: String,
    /// The redirect URI the browser returns to: the caller's base with
    /// `/{issuer_key}/callback` appended. The `{issuer_key}` path segment is
    /// checked against this plan's [`issuer`](SignInPlan::issuer) by the
    /// callback route before the code is exchanged, so one client's several
    /// issuers keep their authorization responses apart.
    pub redirect_uri: String,
    /// The canonical MCP server URL every request binds the token to.
    pub resource: String,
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
        // The authorize URL carries the state and the challenge, and the
        // verifier stands in for the token during the flow: a plan that is
        // printed for a log must not print either.
        formatter
            .debug_struct("SignInPlan")
            .field("authorize_url", &"<redacted>")
            .field("state", &"<redacted>")
            .field("code_verifier", &"<redacted>")
            .field("token_endpoint", &self.token_endpoint)
            .field("client_id", &self.client_id)
            .field("redirect_uri", &self.redirect_uri)
            .field("resource", &self.resource)
            .field("issuer", &self.issuer)
            .field("iss_required", &self.iss_required)
            .finish()
    }
}

/// An OAuth 2.1 client for the MCP servers a Space reaches.
///
/// The client holds one connection pool and the public clients it registered,
/// so one OAuth client may serve many sign-ins. [`OAuthClient::begin`] starts a
/// flow and hands every value the callback needs back to the caller in the
/// [`SignInPlan`]; short-lived browser bindings live in the authentication state
/// backend.
pub struct OAuthClient {
    /// The one connection pool every request of a sign-in shares.
    http: std::sync::Arc<reqwest::Client>,
    /// Whether an endpoint may name a private or loopback address. A
    /// multi-Space deployment reaches public addresses only, and a loopback
    /// service belongs to one tenant.
    allow_private_endpoints: bool,
    /// The public clients registered for one issuer and redirect URI.
    registrations: Mutex<RegistrationCache>,
    /// The short-lived browser bindings for pending sign-ins.
    nonces: std::sync::Arc<dyn crate::auth_state::AuthStateBackend>,
}

/// The public clients one [`OAuthClient`] remembers, oldest first.
///
/// A registration is keyed by issuer and redirect URI. The redirect URI carries
/// the issuer's key, so two issuers that share a redirect base still keep
/// separate registrations. The cache is bounded: the oldest registration is
/// evicted before a new one beyond the bound is added, so a client that signs in
/// to many issuers keeps a fixed memory.
struct RegistrationCache {
    /// The registered client ids, with the order they were added.
    entries: Vec<((String, String), String)>,
}

impl RegistrationCache {
    /// An empty cache.
    fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// The client id registered for one issuer and redirect URI.
    fn get(&self, issuer: &str, redirect_uri: &str) -> Option<String> {
        self.entries
            .iter()
            .find(|((registered_issuer, registered_redirect), _)| {
                registered_issuer == issuer && registered_redirect == redirect_uri
            })
            .map(|(_, client_id)| client_id.clone())
    }

    /// Remembers one registration, evicting the oldest when the cache is full.
    fn insert(&mut self, issuer: &str, redirect_uri: &str, client_id: &str) {
        if let Some(((_, _), registered)) =
            self.entries
                .iter_mut()
                .find(|((registered_issuer, registered_redirect), _)| {
                    registered_issuer == issuer && registered_redirect == redirect_uri
                })
        {
            *registered = client_id.to_owned();
            return;
        }
        if self.entries.len() >= MAX_REGISTRATIONS {
            // `entries` is ordered by insertion, so the first entry is the
            // oldest registration.
            self.entries.remove(0);
        }
        self.entries.push((
            (issuer.to_owned(), redirect_uri.to_owned()),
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
        Self::with_http(std::sync::Arc::new(build_http_client(security)), security)
    }

    /// Builds OAuth state around an existing connection pool.
    #[must_use]
    pub fn with_http(http: std::sync::Arc<reqwest::Client>, security: SecurityPolicy) -> Self {
        Self {
            http,
            allow_private_endpoints: security.allow_private_endpoints,
            registrations: Mutex::new(RegistrationCache::new()),
            nonces: crate::auth_state::local(),
        }
    }

    /// Replaces the transient nonce backend.
    pub fn set_nonces(&mut self, nonces: std::sync::Arc<dyn crate::auth_state::AuthStateBackend>) {
        self.nonces = nonces;
    }

    /// Returns the shared pool for hosting structure tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn http_for_test(&self) -> &std::sync::Arc<reqwest::Client> {
        &self.http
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
    /// selects its authorization server, registers a public client for the
    /// issuer-bound redirect URI when one is not already known, and builds the
    /// authorization URL with a fresh `state` and PKCE verifier. The plan also
    /// carries whether the authorization server's metadata requires the RFC
    /// 9207 `iss` parameter in the authorization response.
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
    ) -> Result<SignInPlan, OAuthError> {
        let target = Target::parse(mcp_url, self.allow_private_endpoints)?;
        validate_redirect_base(redirect_base)?;

        match tokio::time::timeout(
            STEP_TIMEOUT,
            self.begin_flow(&target, redirect_base, headers),
        )
        .await
        {
            Ok(plan) => plan,
            Err(_) => Err(unreachable_error("the sign-in did not finish in time")),
        }
    }

    /// Exchanges one callback's authorization code for an access token.
    ///
    /// The form carries the PKCE verifier and the resource the plan bound the
    /// flow to, and no client authentication: a dynamic client is public. The
    /// token endpoint's transport rule is checked again here, and the plan's
    /// [`issuer`](SignInPlan::issuer) is not needed: the caller compares the
    /// callback's `iss` parameter with it before this exchange.
    ///
    /// # Errors
    ///
    /// Returns [`OAuthError::Unreachable`] when the token endpoint cannot be
    /// reached in time, [`OAuthError::Refused`] when it answers with an OAuth
    /// error, and [`OAuthError::Protocol`] when its answer names no bearer
    /// access token.
    pub async fn finish(&self, plan: &SignInPlan, code: &str) -> Result<String, OAuthError> {
        match tokio::time::timeout(STEP_TIMEOUT, self.finish_flow(plan, code)).await {
            Ok(token) => token,
            Err(_) => Err(unreachable_error(
                "the token request did not finish in time",
            )),
        }
    }

    /// Performs one sign-in's discovery, registration, and URL construction.
    async fn begin_flow(
        &self,
        target: &Target,
        redirect_base: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<SignInPlan, OAuthError> {
        let challenge = self.initialize(&target.url, headers).await?;
        let metadata_url = match challenge.resource_metadata {
            Some(address) => address,
            None => protected_resource_metadata_url(&target.url)?,
        };
        let protected = self
            .metadata(&metadata_url, "the protected resource metadata")
            .await?;

        let resource = protected
            .get("resource")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol_error("the protected resource metadata names no resource"))?;
        if resource != target.resource {
            return Err(protocol_error(
                "the protected resource metadata names another resource",
            ));
        }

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
        require_identifier(
            &issuer,
            "the authorization server address",
            self.allow_private_endpoints,
        )?;

        let metadata = self
            .authorization_server_metadata(&issuer, issuer_text)
            .await?;
        let authorization_endpoint = endpoint(
            &metadata,
            "authorization_endpoint",
            self.allow_private_endpoints,
        )?;
        let token_endpoint = endpoint(&metadata, "token_endpoint", self.allow_private_endpoints)?;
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
        let registration_endpoint = registration_endpoint(&metadata, self.allow_private_endpoints)?;
        // Bind the redirect to the issuer before any client registration: the
        // redirect URI is issuer-specific, so a registration for another
        // issuer's callback can never receive this flow's authorization
        // response.
        let redirect_uri = redirect_uri_for(redirect_base, issuer_text);

        let client_id = match self.cached_client(issuer_text, &redirect_uri) {
            Some(client_id) => client_id,
            None => {
                let Some(registration_endpoint) = registration_endpoint else {
                    return Err(protocol_error(
                        "the authorization server does not support dynamic registration",
                    ));
                };
                let client_id = self.register(&registration_endpoint, &redirect_uri).await?;
                self.remember_client(issuer_text, &redirect_uri, &client_id);
                client_id
            }
        };

        let state = random_value();
        let code_verifier = random_value();
        let code_challenge = challenge_for(&code_verifier);
        // The MCP server's challenge names the scope it needs; the protected
        // resource metadata's list is the fallback.
        let scope = challenge
            .scope
            .filter(|scope| !scope.is_empty())
            .or_else(|| requested_scope(&protected));
        let mut authorize_url = authorization_endpoint;
        {
            let mut parameters = authorize_url.query_pairs_mut();
            parameters.append_pair("response_type", "code");
            parameters.append_pair("client_id", &client_id);
            parameters.append_pair("redirect_uri", &redirect_uri);
            parameters.append_pair("state", &state);
            parameters.append_pair("code_challenge", &code_challenge);
            parameters.append_pair("code_challenge_method", "S256");
            parameters.append_pair("resource", &target.resource);
            if let Some(scope) = &scope {
                parameters.append_pair("scope", scope);
            }
        }

        Ok(SignInPlan {
            authorize_url,
            state,
            code_verifier,
            token_endpoint,
            client_id,
            redirect_uri,
            resource: target.resource.clone(),
            issuer: issuer_text.to_owned(),
            iss_required,
        })
    }

    /// Exchanges one code for the access token the plan's flow was for.
    async fn finish_flow(&self, plan: &SignInPlan, code: &str) -> Result<String, OAuthError> {
        if code.is_empty() {
            return Err(protocol_error("no authorization code was given"));
        }
        require_secure_url(
            &plan.token_endpoint,
            "the token endpoint",
            self.allow_private_endpoints,
        )?;

        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", plan.code_verifier.as_str()),
            ("redirect_uri", plan.redirect_uri.as_str()),
            ("client_id", plan.client_id.as_str()),
            ("resource", plan.resource.as_str()),
        ];
        let response = self
            .http
            .post(plan.token_endpoint.clone())
            .form(&form)
            .send()
            .await
            .map_err(|_| unreachable_error("the authorization server could not be reached"))?;
        let status = response.status();
        let body = read_body(response).await?;
        let answer: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);

        if !status.is_success() {
            let code = answer
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(refused_error(code));
        }

        bearer_access_token(&answer)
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
    ) -> Result<Challenge, OAuthError> {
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
            .http
            .post(url.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .headers(configured_headers(headers))
            .json(&message)
            .send()
            .await
            .map_err(|_| unreachable_error("the MCP server could not be reached"))?;
        let status = response.status();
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
            return Ok(Challenge {
                resource_metadata: None,
                scope,
            });
        };
        let address = reqwest::Url::parse(&address)
            .map_err(|_| protocol_error("the protected resource metadata address is not valid"))?;
        require_secure_url(
            &address,
            "the protected resource metadata address",
            self.allow_private_endpoints,
        )?;
        Ok(Challenge {
            resource_metadata: Some(address),
            scope,
        })
    }

    /// Fetches one JSON metadata document without following a redirect.
    async fn metadata(&self, url: &reqwest::Url, what: &str) -> Result<Value, OAuthError> {
        require_secure_url(url, what, self.allow_private_endpoints)?;
        let answer = tokio::time::timeout(METADATA_TIMEOUT, async {
            let response = self
                .http
                .get(url.clone())
                .send()
                .await
                .map_err(|_| unreachable_error(format!("{what} could not be reached")))?;
            let status = response.status();
            let body = read_body(response).await?;
            Ok::<_, OAuthError>((status, body))
        })
        .await;
        let (status, body) = match answer {
            Ok(answer) => answer?,
            Err(_) => return Err(unreachable_error(format!("{what} did not answer in time"))),
        };
        if !status.is_success() {
            return Err(protocol_error(format!(
                "{what} answered with HTTP {}",
                status.as_u16()
            )));
        }
        serde_json::from_slice(&body)
            .map_err(|_| protocol_error(format!("{what} is not valid JSON")))
    }

    /// Registers one public client for the redirect URI.
    async fn register(
        &self,
        endpoint: &reqwest::Url,
        redirect_uri: &str,
    ) -> Result<String, OAuthError> {
        require_secure_url(
            endpoint,
            "the client registration endpoint",
            self.allow_private_endpoints,
        )?;
        let request = json!({
            "redirect_uris": [redirect_uri],
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "client_name": "Neha",
        });
        let response = self
            .http
            .post(endpoint.clone())
            .json(&request)
            .send()
            .await
            .map_err(|_| {
                unreachable_error("the client registration endpoint could not be reached")
            })?;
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

    /// Returns the public client registered for one issuer and redirect URI.
    fn cached_client(&self, issuer: &str, redirect_uri: &str) -> Option<String> {
        let registrations = self
            .registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registrations.get(issuer, redirect_uri)
    }

    /// Keeps the public client one issuer registered for a redirect URI.
    fn remember_client(&self, issuer: &str, redirect_uri: &str, client_id: &str) {
        let mut registrations = self
            .registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registrations.insert(issuer, redirect_uri, client_id);
    }
}

impl Default for OAuthClient {
    fn default() -> Self {
        Self::new()
    }
}

/// Builds the OAuth pool under one deployment's egress policy.
pub fn build_http_client(security: SecurityPolicy) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        // A redirect could leave the address rule behind; a server answers
        // where it was asked.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(METADATA_TIMEOUT)
        .timeout(STEP_TIMEOUT);
    if !security.allow_private_endpoints {
        // A proxy would resolve the destination outside the policy, and a
        // public name must not resolve to a private address.
        builder = builder
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(EgressResolver {
                allow_loopback: false,
            }));
    }
    builder
        .build()
        .expect("the OAuth HTTP client could not be built")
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
    fn parse(mcp_url: &str, allow_private_endpoints: bool) -> Result<Self, OAuthError> {
        let text = mcp_url.trim();
        let url = reqwest::Url::parse(text)
            .map_err(|_| protocol_error("the MCP server URL is not valid"))?;
        require_secure_url(&url, "the MCP server URL", allow_private_endpoints)?;
        let resource = canonical_identifier(text, &url);

        Ok(Self { url, resource })
    }
}

/// The canonical text of one URL: lowercase scheme and host, no default port,
/// and no trailing slash the caller did not write.
fn canonical_identifier(text: &str, url: &reqwest::Url) -> String {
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
fn protected_resource_metadata_url(resource: &reqwest::Url) -> Result<reqwest::Url, OAuthError> {
    let mut base = resource.clone();
    base.set_query(None);
    base.set_fragment(None);
    let path = base.path();
    let path = if path == "/" { "" } else { path };
    base.join(&format!("/.well-known/oauth-protected-resource{path}"))
        .map_err(|_| protocol_error("the protected resource metadata address is not valid"))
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
        "http" => is_loopback(url),
        _ => false,
    };

    transport && url.username().is_empty() && url.password().is_none()
}

/// Whether one fetched address meets the transport rule.
fn require_secure_url(
    url: &reqwest::Url,
    what: &str,
    allow_private_endpoints: bool,
) -> Result<(), OAuthError> {
    // reqwest connects an IP literal without calling the DNS resolver, so the
    // literal itself must pass the deployment's address policy.
    if secure(url)
        && (allow_private_endpoints
            || destination_is_allowed(url.host_str().unwrap_or_default(), false))
    {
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
    allow_private_endpoints: bool,
) -> Result<(), OAuthError> {
    require_secure_url(url, what, allow_private_endpoints)?;
    if url.query().is_some() || url.fragment().is_some() {
        return Err(protocol_error(format!(
            "{what} must carry no query or fragment"
        )));
    }

    Ok(())
}

/// Whether the URL's host is the Space's own machine.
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

/// One required endpoint of the authorization server metadata.
fn endpoint(
    metadata: &Value,
    field: &str,
    allow_private_endpoints: bool,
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
    require_secure_url(&url, &format!("the `{field}`"), allow_private_endpoints)?;

    Ok(url)
}

/// The optional client registration endpoint of the authorization server
/// metadata.
fn registration_endpoint(
    metadata: &Value,
    allow_private_endpoints: bool,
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
    require_secure_url(&url, "the `registration_endpoint`", allow_private_endpoints)?;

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

/// The scope the protected resource metadata asks for, space-joined.
fn requested_scope(metadata: &Value) -> Option<String> {
    let scopes = metadata.get("scopes_supported")?.as_array()?;
    let scopes: Vec<&str> = scopes.iter().filter_map(Value::as_str).collect();
    if scopes.is_empty() {
        return None;
    }

    Some(scopes.join(" "))
}

/// The bearer access token one token answer names.
fn bearer_access_token(answer: &Value) -> Result<String, OAuthError> {
    let token_type = answer
        .get("token_type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !token_type.eq_ignore_ascii_case("bearer") {
        return Err(protocol_error(
            "the authorization server did not return a bearer token",
        ));
    }
    let token = answer
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| protocol_error("the authorization server did not return an access token"))?;

    Ok(token.to_owned())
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
/// RFC 8414 section 3.3 compares the two values as strings: a document whose
/// `issuer` differs in any byte belongs to another authorization server.
fn validate_issuer(metadata: &Value, issuer: &str) -> Result<(), OAuthError> {
    let named = metadata
        .get("issuer")
        .and_then(Value::as_str)
        .ok_or_else(|| protocol_error("the authorization server metadata names no issuer"))?;
    if named != issuer {
        return Err(protocol_error(
            "the authorization server metadata names another issuer",
        ));
    }

    Ok(())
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
