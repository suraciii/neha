//! MCP OAuth browser sign-in: binding, callback validation, and flow cookies.

use std::sync::Arc;

use axum::extract::{Path as PathParams, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, SET_COOKIE,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use serde::Deserialize;
use subtle::ConstantTimeEq as _;

use crate::commands;
use crate::commands::{
    SIGN_IN_CANCELLED, SIGN_IN_EXPIRED, SIGN_IN_INCOMPLETE, SIGN_IN_TTL, SignInStatus,
};

use super::{
    ResolvedOrigin, SpaceServer, browser_session, cookie_token, request_origin, resolve_headers,
};

/// The fixed refusal of a Client ID Metadata Document request.
///
/// A request on an origin that cannot be a client metadata origin, or for a
/// key that is not an issuer key, learns nothing: the answer names no origin,
/// no key, and no authorization metadata.
const NO_CLIENT_METADATA: &str = "no such OAuth client metadata";

/// The prefix of the cookie that binds a browser flow to its browser.
///
/// The sign-in's id is appended to the name (see [`sign_in_cookie_name`]), so
/// one flow's binding is only ever written or cleared by that flow's own
/// steps.
const SIGN_IN_COOKIE_PREFIX: &str = "neha_signin";

/// The query the bind route carries.
#[derive(Deserialize)]
pub(super) struct SignInBindQuery {
    /// The sign-in the start answered with.
    sign_in: Id,
    /// The one-time ticket the start's bind URL carries.
    ///
    /// A browser without the Space session cookie (the Desktop shell's
    /// external browser or Android's Custom Tabs) uses the ticket to bind
    /// the flow. The route ignores it when the session cookie authenticates
    /// the initiating account.
    #[serde(default)]
    ticket: Option<String>,
    /// The client that opened the bind URL, when its callback page can return
    /// to a native app. Only `android` is recognized.
    #[serde(default)]
    app_return: Option<String>,
}

/// The query an authorization server returns the browser with.
#[derive(Deserialize)]
pub(super) struct SignInCallbackQuery {
    /// The authorization code, when the person approved.
    #[serde(default)]
    code: Option<String>,
    /// The state token the plan named.
    #[serde(default)]
    state: Option<String>,
    /// The authorization server's error, when it refused or failed. It is
    /// never rendered or polled.
    #[serde(default)]
    error: Option<String>,
    /// The issuer the authorization server named, when it names one here
    /// (RFC 9207): the plan's issuer checked byte for byte.
    #[serde(default)]
    iss: Option<String>,
}

/// The page a finished sign-in shows.
///
/// The pages are fixed: the browser's history must not keep the state token,
/// the code, or a token endpoint's error, so none of them is ever rendered.
const SIGN_IN_FINISHED_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>MCP sign-in finished</title></head><body><h1>MCP sign-in finished</h1>\
<p>The Space stored the credential. You can close this window and return to Neha.</p></body></html>";

/// The page a sign-in that did not finish shows.
const SIGN_IN_FAILED_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>MCP sign-in failed</title></head><body><h1>MCP sign-in failed</h1>\
<p>The sign-in did not finish. You can close this window and try again from Neha.</p></body></html>";

/// The page a finished Android app handoff shows.
///
/// The page sends the browser back to the Neha app through the fixed
/// zero-secret `neha://auth-done` deep link, which only brings the app forward
/// and refreshes its status. The link stays visible for a browser that blocks
/// a script-initiated navigation to an app scheme.
const SIGN_IN_FINISHED_ANDROID_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>MCP sign-in finished</title></head><body><h1>MCP sign-in finished</h1>\
<p>The Space stored the credential. Returning to Neha.</p>\
<p><a href=\"neha://auth-done\">Return to Neha</a></p>\
<script>window.location.assign(\"neha://auth-done\");</script></body></html>";

/// The document policy the Android handoff's finished page needs for its one
/// fixed script, allowed by its exact SHA-256 hash. It loads nothing, submits
/// nothing, and may not be framed.
const SIGN_IN_ANDROID_PAGE_CSP: &str = "default-src 'none'; script-src 'sha256-cg9ECaeSiu6vOWH/X71rlNsUhmA2OHhfATF94/OQrq0='; \
base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

fn sign_in_page(status: StatusCode, page: &'static str) -> Response {
    sign_in_page_with_policy(status, page, None)
}

fn sign_in_page_with_policy(
    status: StatusCode,
    page: &'static str,
    csp: Option<&'static str>,
) -> Response {
    let mut response = (
        status,
        [
            (CONTENT_TYPE, "text/html; charset=utf-8"),
            (CACHE_CONTROL, "no-store"),
        ],
        page,
    )
        .into_response();
    if let Some(csp) = csp {
        response
            .headers_mut()
            .insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp));
    }
    response
}

/// The name of the cookie that binds one browser flow to its browser.
///
/// The sign-in's id is part of the name, and a UUID's text is letters, digits,
/// and hyphens, which a cookie name admits. The distinct name is what keeps two
/// flows of one account apart: an older flow's bind answer that reaches the
/// browser after a newer flow bound it writes its own name, so the browser
/// keeps the newer flow's binding instead of overwriting it.
pub(super) fn sign_in_cookie_name(sign_in: Id) -> String {
    format!("{SIGN_IN_COOKIE_PREFIX}_{sign_in}")
}

/// The cookie that binds one browser flow to the browser that started it.
///
/// The cookie is first-party: the bind route runs on the Space's own origin,
/// so the authorization server's redirect carries it back. It is scoped to the
/// sign-in paths, script cannot read it, and it lasts no longer than the flow.
pub(super) fn sign_in_cookie(sign_in: Id, nonce: &str, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{}={nonce}; Path=/api/mcp/signin; HttpOnly; SameSite=Lax; Max-Age={}{secure}",
        sign_in_cookie_name(sign_in),
        SIGN_IN_TTL.as_secs()
    )
}

/// The header that clears one flow's binding once the callback consumed it.
pub(super) fn sign_in_cookie_cleared(sign_in: Id, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "{}=; Path=/api/mcp/signin; HttpOnly; SameSite=Lax; Max-Age=0{secure}",
        sign_in_cookie_name(sign_in)
    )
}

/// Answers one browser step with a page that also clears the flow's binding
/// cookie.
fn sign_in_response(secure: bool, sign_in: Id, status: StatusCode, page: &'static str) -> Response {
    sign_in_response_with_policy(secure, sign_in, status, page, None)
}

fn sign_in_response_with_policy(
    secure: bool,
    sign_in: Id,
    status: StatusCode,
    page: &'static str,
    csp: Option<&'static str>,
) -> Response {
    let mut response = sign_in_page_with_policy(status, page, csp);
    if let Ok(value) = HeaderValue::from_str(&sign_in_cookie_cleared(sign_in, secure)) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

/// Returns whether a callback's binding cookie carries its flow's nonce.
///
/// Both values must be present and equal: a missing cookie and a missing
/// nonce are two absent bindings, not a match. The comparison is constant time
/// so a refusal does not reveal the stored nonce byte by byte.
fn binding_cookie_matches_nonce(cookie: Option<&str>, nonce: Option<&str>) -> bool {
    match (cookie, nonce) {
        (Some(cookie), Some(nonce)) if !cookie.is_empty() && !nonce.is_empty() => {
            bool::from(cookie.as_bytes().ct_eq(nonce.as_bytes()))
        }
        _ => false,
    }
}

/// Binds one browser flow to the browser that started it.
///
/// The route is same-origin and first-party. A page of this Space opens it
/// with `window.open` on the Space's own origin; that is a same-site
/// top-level navigation, so the browser sends the initiating account's
/// `SameSite=Strict` session cookie. A browser flow requires that session and
/// checks it is the account that started the sign-in before it sets the nonce
/// cookie: a URL forwarded to another browser gets a generic failure page that
/// names neither the sign-in nor the account, and nothing is set.
///
/// A browser without the Space session (the Desktop shell's external browser
/// or Android's Chrome Custom Tabs) may bind the same flow with the one-time
/// ticket the start put on the bind URL. The ticket is 256 random bits (43
/// base64url characters), lasts at most 120 seconds, is spent by the first
/// successful bind, and is checked under the sign-ins lock with the flow
/// record: only a pending, unexpired flow on the origin that started it and
/// with its binding nonce still stored binds. The answer sets the same nonce
/// cookie and redirects to the provider with `Referrer-Policy: no-referrer`,
/// so the ticket never leaves the first-party bind URL. A failed bind answers
/// the same fixed page without the ticket or the sign-in id, and the ticket is
/// never logged. A bare loopback alias (`127.0.0.1`, `localhost`, `[::1]`) is
/// not a browser origin and is refused before the flow or ticket is touched.
///
/// A command line flow is different: the authenticated command line is the
/// initiator, and its finish is an authenticated command, so the browser that
/// opens the bind URL need not be signed in to this Space (a fresh browser
/// profile has no session at all). Such a flow binds without a session and
/// redirects to the provider, but sets no nonce cookie: the loopback receiver
/// and the authenticated finish are what bind the second hop, and a command
/// line flow owns no browser binding.
///
/// Only a pending flow may bind. A finished, failed, replaced, or exchanging
/// one already has or had its browser, so binding it again reads the same
/// failure page and sets nothing: a terminal flow's bind must not displace the
/// binding of the flow that replaced it.
///
/// A browser flow binds only on the origin that started it and only while its
/// binding nonce is stored. The nonce cookie must come back to the origin that
/// stored it, so another origin this Space serves, or a flow whose nonce is
/// gone, reads the same generic failure and is never redirected to the
/// provider.
///
/// The initiating browser's session is authenticated before the flow's record
/// is checked, and the check and the answer are one critical section under the
/// sign-ins lock: a flow a second start replaced while this request was
/// authenticating is refused instead of being answered from a snapshot taken
/// before the wait. Each flow's cookie carries its own name (see
/// [`sign_in_cookie_name`]), so a bind answer decided just before a
/// replacement writes only the older flow's name and cannot disturb the newer
/// flow's binding even when the browser receives it later.
///
/// The authorization server's redirect back is cross-site and the callback
/// route therefore never asks for the session cookie; the nonce cookie binds
/// the second hop to the browser the first hop ran in.
pub(super) async fn mcp_sign_in_bind(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Query(query): Query<SignInBindQuery>,
) -> Response {
    let app_return = query.app_return.as_deref() == Some("android");
    // A command line flow's browser needs no Space session, so first read which
    // kind of flow the URL names. Only that immutable flag is read here; the
    // whole record is read again under the lock below, after the identity
    // lookup, so a replacement meanwhile is still seen.
    let cli = {
        let signins = server.signins.lock().await;
        signins
            .get(&query.sign_in)
            .is_some_and(|pending| pending.cli)
    };
    // A browser flow binds only on a browser-facing origin: a bare loopback
    // alias owns no session or binding cookie, so it is refused before the
    // flow record or its ticket is touched.
    let resolved = if cli {
        None
    } else {
        match resolve_headers(&server, &headers).filter(ResolvedOrigin::is_browser) {
            Some(resolved) => Some(resolved),
            None => return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE),
        }
    };
    let browser_origin = resolved.as_ref().map(|resolved| resolved.origin.clone());
    let nonce = match browser_origin.as_deref() {
        Some(origin) => server.oauth.nonce(origin, query.sign_in).await,
        None => None,
    };
    // Authenticate the initiating browser before the flow's record is read: the
    // identity lookup may wait, and a flow a second start replaces while it does
    // must be refused by the check under the lock, not answered from a snapshot
    // taken before the wait.
    let session = if cli {
        None
    } else {
        browser_session(&server, &headers).await
    };
    // Decide and build the whole answer under the lock, and await nothing after
    // releasing it: a second start cannot replace the flow between the checks
    // and the Set-Cookie the browser receives.
    let mut signins = server.signins.lock().await;
    commands::sweep_sign_ins(&mut signins);
    // An unknown or expired sign-in and a foreign browser all read the same
    // page: it names neither the sign-in nor the account.
    let Some(pending) = signins.get_mut(&query.sign_in) else {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    };
    // Only a flow still waiting for its browser may bind. A flow that is
    // exchanging, finished, failed, or replaced has already been spent (or was
    // replaced by one whose binding this browser holds), so its bind sets no
    // cookie.
    if !matches!(pending.status, SignInStatus::Pending) {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    }
    if pending.created_at.elapsed() >= SIGN_IN_TTL {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    }
    // Only the account that started a browser flow lets its browser bind the
    // flow. Another account learns nothing: the failure names neither the
    // sign-in nor the account it belongs to. A command line flow's bind is
    // authenticated by the command that started it, not by this browser.
    if !pending.cli {
        let Some(browser_origin) = browser_origin.as_deref() else {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        };
        // The browser must come back to the origin that started the flow and
        // to the nonce that origin stored. Redirecting without a binding
        // would hand the browser to the provider with no cookie and leave the
        // callback unbound.
        if pending.origin != browser_origin || nonce.is_none() {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        if let Some(session) = session.as_ref() {
            if pending.account != session.id {
                return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
            }
        } else if !pending.bind_ticket_matches(query.ticket.as_deref()) {
            // A browser without the Space session binds only with the
            // flow's short-lived one-time ticket.
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        // The bind URL is a handle to the flow. Once a bind succeeds, its
        // ticket is spent even when the session cookie authenticated this
        // request: a copied URL cannot bind the flow from another browser.
        pending.bind_ticket = None;
        // Android's Custom Tabs handoff names the app on the bind URL so the
        // finished callback page can return through the fixed
        // `neha://auth-done` deep link. It changes no validation; a rebind
        // without the marker resets it.
        pending.app_return = app_return;
    }
    let secure = resolved
        .as_ref()
        .is_some_and(|resolved| resolved.secure_cookie);
    let mut response = StatusCode::FOUND.into_response();
    let response_headers = response.headers_mut();
    // The nonce cookie is the browser flow's binding, and its name carries this
    // flow's sign-in, so no other flow writes it. A command line flow sets
    // none: it owns no browser binding.
    if !pending.cli
        && let Some(nonce) = nonce.as_deref()
        && let Ok(cookie) = HeaderValue::from_str(&sign_in_cookie(query.sign_in, nonce, secure))
    {
        response_headers.insert(SET_COOKIE, cookie);
    }
    if let Ok(location) = HeaderValue::from_str(pending.plan.authorize_url.as_str()) {
        response_headers.insert(axum::http::header::LOCATION, location);
    }
    if let Ok(value) = HeaderValue::from_str("no-store") {
        response_headers.insert(CACHE_CONTROL, value);
    }
    // The redirect target must not learn the first-party bind URL, whose
    // ticket would otherwise travel in the Referer header.
    response_headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response
}

/// Finishes a browser sign-in.
///
/// The route needs no session cookie: a browser navigation arrives from the
/// authorization server without one. It is authenticated by the state token,
/// by the nonce cookie the bind route set for that flow (its name carries the
/// sign-in id, so another flow's cookie never matches), and by the issuer key
/// in its path, so a callback forwarded to, or replayed by, another browser or
/// addressed to another issuer's callback is refused. The state is single use
/// and cleared before the token exchange, so a replayed callback finds nothing.
pub(super) async fn mcp_sign_in_callback(
    State(server): State<Arc<SpaceServer>>,
    PathParams(key): PathParams<String>,
    headers: HeaderMap,
    Query(query): Query<SignInCallbackQuery>,
) -> Response {
    let secure = server.request_secure(&headers);
    let browser_origin = request_origin(&server, &headers);
    let Some(state) = query.state.as_deref().filter(|state| !state.is_empty()) else {
        return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
    };
    // Claim the flow under the lock and copy what the exchange needs: the
    // token endpoint wait must not hold the sign-ins.
    let (pending, origin) = {
        let mut signins = server.signins.lock().await;
        commands::sweep_sign_ins(&mut signins);
        let Some(sign_in) = signins
            .iter()
            .find(|(_, pending)| {
                !pending.cli && !pending.plan.state.is_empty() && pending.plan.state == state
            })
            .map(|(sign_in, _)| *sign_in)
        else {
            // An unknown or spent state names no flow. This answer may arrive
            // in the browser a newer flow has since bound, so it must set and
            // clear no cookie: its page must leave that binding alone.
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        };
        let pending = signins
            .get_mut(&sign_in)
            .expect("the sign-in was just found");
        // The flow completes only on the origin that started it. A callback
        // delivered to another origin this Space serves carries no binding
        // there: it is refused before the flow's state is read further, so it
        // neither consumes the flow nor clears any cookie.
        if pending.origin != browser_origin {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        let origin = pending.origin.clone();
        // The binding cookie is read only once the flow is matched: its name is
        // the flow's own (see [`sign_in_cookie_name`]), so one flow's cookie
        // cannot satisfy another, and this answer clears only this flow's.
        let cookie = cookie_token(&headers, &sign_in_cookie_name(sign_in));
        let nonce = server.oauth.nonce(&origin, sign_in).await;
        // The redirect URI the authorization server returned to carries the
        // issuer key the plan was discovered from. A callback under another
        // issuer's key is a mix-up (or a wrong path): it is refused before the
        // cookie is compared and before any code is exchanged, the flow is not
        // spent by it, and nothing is set.
        if key != crate::oauth::issuer_key(&pending.plan.issuer) {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        // Only the browser the bind route gave the nonce to completes the
        // flow; the state token alone confirms nothing about who is here. Both
        // the cookie and the stored nonce must be present and match, and a
        // foreign browser's request sets and clears nothing.
        if !binding_cookie_matches_nonce(cookie, nonce.as_deref()) {
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        // An expired flow is spent without being exchanged. It may have been
        // abandoned before a newer flow was bound, so it clears no cookie
        // either; only a flow this request claims may clear the binding.
        if pending.created_at.elapsed() >= SIGN_IN_TTL {
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_EXPIRED.to_owned(),
            };
            return sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE);
        }
        // RFC 9207's `iss` names the authorization server that answered. An
        // answer that names another one would hand this flow's code to the
        // wrong issuer, and a server whose metadata advertised the parameter
        // always names its issuer. The request matched the state and the
        // nonce, so its failure clears the binding cookie it consumed.
        if !commands::accepts_response_issuer(&pending.plan, query.iss.as_deref()) {
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_INCOMPLETE.to_owned(),
            };
            return sign_in_response(
                secure,
                sign_in,
                StatusCode::BAD_REQUEST,
                SIGN_IN_FAILED_PAGE,
            );
        }
        if query.error.is_some() {
            // The authority's own words never reach the browser or a client.
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_CANCELLED.to_owned(),
            };
            return sign_in_response(
                secure,
                sign_in,
                StatusCode::BAD_REQUEST,
                SIGN_IN_FAILED_PAGE,
            );
        }
        if query.code.as_deref().is_none_or(|code| code.is_empty()) {
            pending.plan.state.clear();
            pending.status = SignInStatus::Failed {
                reason: SIGN_IN_CANCELLED.to_owned(),
            };
            return sign_in_response(
                secure,
                sign_in,
                StatusCode::BAD_REQUEST,
                SIGN_IN_FAILED_PAGE,
            );
        }
        // Admit the exchange: spending the state and marking the flow
        // executing are one step under the lock, so a replayed callback finds
        // nothing and a newer sign-in can still replace the flow while the
        // token request runs outside the lock.
        let exchange = pending.begin_exchange(sign_in);
        (exchange, origin)
    };
    server.oauth.forget_nonce(&origin, pending.sign_in).await;
    // Finishing a sign-in writes the connected server and its Vault entries,
    // so it admits like every other write. The refusal answers the existing
    // failure page with Service Unavailable and spends the flow: the browser
    // cannot retry it, and the command line reads a failed sign-in instead of
    // waiting for its time to expire.
    let context = server.command_context();
    if let Err(error) = commands::admit_write_gate(&context, pending.account, true).await {
        tracing::warn!(
            target: "neha::signin",
            event = "mcp.signin.refused",
            "the sign-in was not admitted: {error}"
        );
        let mut signins = server.signins.lock().await;
        if let Some(flow) = signins.get_mut(&pending.sign_in)
            && matches!(flow.status, SignInStatus::Executing)
        {
            flow.status = SignInStatus::Failed {
                reason: SIGN_IN_CANCELLED.to_owned(),
            };
        }
        drop(signins);
        return sign_in_response(
            secure,
            pending.sign_in,
            StatusCode::SERVICE_UNAVAILABLE,
            SIGN_IN_FAILED_PAGE,
        );
    }
    let code = query.code.as_deref().unwrap_or_default();
    let writes = commands::SignInWrites {
        store: server.store.as_ref(),
        state: &server.state,
        secrets: &server.secrets,
        locks: &server.locks,
        mcp_tools: &server.plane.mcp_tools,
        config: server.plane.config.as_ref(),
        deployment_plugins: server.plane.deployment_plugins.as_ref(),
    };
    match commands::exchange_and_commit(&server.oauth, &server.signins, &pending, code, writes)
        .await
    {
        Ok(commands::SignInCommit::Committed { .. }) => {
            if pending.app_return {
                sign_in_response_with_policy(
                    secure,
                    pending.sign_in,
                    StatusCode::OK,
                    SIGN_IN_FINISHED_ANDROID_PAGE,
                    Some(SIGN_IN_ANDROID_PAGE_CSP),
                )
            } else {
                sign_in_response(
                    secure,
                    pending.sign_in,
                    StatusCode::OK,
                    SIGN_IN_FINISHED_PAGE,
                )
            }
        }
        // The record did not change, so the client reads a fixed sentence.
        Ok(commands::SignInCommit::Failed { .. }) => sign_in_response(
            secure,
            pending.sign_in,
            StatusCode::BAD_REQUEST,
            SIGN_IN_FAILED_PAGE,
        ),
        // A newer sign-in replaced this flow while its token was in flight:
        // the token is discarded and no binding is cleared. The newer flow's
        // cookie is its own name, so this answer cannot disturb it.
        Ok(commands::SignInCommit::Discarded) => {
            sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE)
        }
        // The token endpoint's own error is not a client's to read. Only a
        // delivery that still owns this flow clears its binding cookie.
        Err(failure) => sign_in_failed_response(secure, pending.sign_in, failure.owned),
    }
}

/// Serves this Space's stateless Client ID Metadata Document for one issuer.
///
/// The document's `client_id` is its own URL, its `client_uri` is the Space's
/// origin, and its `redirect_uris` name exactly the issuer-keyed browser
/// callback on that origin. An authorization server fetches the document
/// without a Space session, so the route is unauthenticated; its only input is
/// the public issuer key, and it carries no secret, query, or per-flow state.
///
/// Only a public HTTPS origin can be a client metadata origin: an HTTP,
/// loopback, or private origin answers the uniform refusal. The origin comes
/// from the same request-origin helper the callback uses, which only admits a
/// Host this Space serves; forwarded headers are not read.
pub(super) async fn oauth_client_metadata(
    State(server): State<Arc<SpaceServer>>,
    PathParams(document): PathParams<String>,
    headers: HeaderMap,
) -> Response {
    let Some(key) = document.strip_suffix(".json").filter(|key| {
        key.len() == 16
            && key
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }) else {
        return crate::error::ApiError::not_found(NO_CLIENT_METADATA).into_response();
    };
    let origin = request_origin(&server, &headers);
    let Some(origin) = crate::oauth::public_https_origin(&origin) else {
        return crate::error::ApiError::not_found(NO_CLIENT_METADATA).into_response();
    };
    let client_id = format!("{origin}{}/{key}.json", crate::oauth::CLIENT_METADATA_PATH);
    let redirect_uri = format!(
        "{origin}{}/{key}/callback",
        crate::commands::SIGN_IN_CALLBACK_PATH
    );
    let document = serde_json::json!({
        "client_id": client_id,
        "client_name": "Neha",
        "client_uri": origin,
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    (
        StatusCode::OK,
        [
            (CONTENT_TYPE, "application/json"),
            (CACHE_CONTROL, "public, max-age=300"),
        ],
        document.to_string(),
    )
        .into_response()
}

/// Answers a browser callback whose exchange produced no credential.
///
/// Only a delivery that still owns its flow clears that flow's binding cookie:
/// a replaced flow's answer may arrive after a newer flow bound the same
/// browser, and clearing only this flow's cookie leaves the newer flow's
/// binding alone.
fn sign_in_failed_response(secure: bool, sign_in: Id, owned: bool) -> Response {
    if owned {
        sign_in_response(
            secure,
            sign_in,
            StatusCode::BAD_REQUEST,
            SIGN_IN_FAILED_PAGE,
        )
    } else {
        sign_in_page(StatusCode::BAD_REQUEST, SIGN_IN_FAILED_PAGE)
    }
}

#[cfg(test)]
mod tests {
    use super::binding_cookie_matches_nonce;

    #[test]
    fn a_browser_binding_requires_both_a_cookie_and_the_stored_nonce() {
        assert!(binding_cookie_matches_nonce(Some("nonce"), Some("nonce")));
        assert!(!binding_cookie_matches_nonce(Some("nonce"), Some("other")));
        assert!(!binding_cookie_matches_nonce(Some(""), Some("")));
        assert!(!binding_cookie_matches_nonce(None, None));
        assert!(!binding_cookie_matches_nonce(Some("nonce"), None));
        assert!(!binding_cookie_matches_nonce(None, Some("nonce")));
    }
}
