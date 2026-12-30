//! The Space-lifecycle half of the root-domain surface: creating, entering,
//! listing, renaming, freezing, restoring, leaving, and inviting into Spaces.
//!
//! These handlers need the live DeploymentRuntime; the account and directory
//! endpoints live in the sibling Control Plane routes.

use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequestParts, OriginalUri, Path as AxumPath};
use axum::http::Uri;
use axum::http::header::CONTENT_TYPE;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, patch, post, put};
use neha::deployment::DeploymentMode;
use neha::id::Id;
use neha_host_api::endpoints as ep;
use neha_host_api::routes::{DirectRenewGrantResponse, EnterSpaceRequest};
use serde::Deserialize;
use serde_json::{Value, json};

use std::net::IpAddr;
use std::path::Component;
use std::sync::Weak;

use super::direct::DirectPeerAuth;
use super::routes::*;
use super::*;

/// The Space-lifecycle router's state: the Control Plane answers the shared
/// Host Session question, and the `Weak` runtime lets a request reach the live
/// deployment without the cached router keeping it alive.
pub(super) type SpaceState = (Arc<ControlPlane>, Weak<DeploymentRuntime>);

/// One request's live Deployment runtime, upgraded from the router state.
///
/// The cached router holds only a `Weak` to the runtime, so it never forms an
/// `Arc` cycle with [`DeploymentRuntime`]; a request that outlives the runtime
/// answers `503 Service Unavailable`.
pub(super) struct LiveHosting(pub(super) Arc<DeploymentRuntime>);

impl FromRequestParts<SpaceState> for LiveHosting {
    type Rejection = HostApiError;

    async fn from_request_parts(
        _parts: &mut Parts,
        state: &SpaceState,
    ) -> Result<Self, Self::Rejection> {
        state
            .1
            .upgrade()
            .map(LiveHosting)
            .ok_or_else(|| HostApiError::service_unavailable("the deployment is shutting down"))
    }
}

pub(crate) fn router(hosting: &Arc<DeploymentRuntime>) -> Router {
    let router = Router::new()
        .route(ep::SETUP, post(setup))
        .route(ep::SETUP_DESKTOP, post(setup_desktop))
        .route(ep::SESSION_DESKTOP, post(redeem_desktop_session))
        .route(ep::SESSION_BROWSER_HANDOFF, post(create_browser_handoff))
        .route(
            ep::SESSION_BROWSER_HANDOFF_REDEEM,
            post(redeem_browser_handoff),
        )
        .route(ep::DIRECT_RENEW_GRANT, post(renew_direct_grant))
        .route(ep::SPACES, get(spaces).post(create_space))
        .route(ep::SPACES_BY_ID, patch(rename_space))
        .route(ep::SPACES_BY_ID_ENTER, post(enter))
        .route(ep::SPACES_BY_ID_LEAVE, post(leave))
        .route(ep::SPACES_BY_ID_LEAVE_IMPACT, get(leave_impact))
        .route(ep::SPACES_BY_ID_DELETE, post(delete_space))
        .route(ep::ADMIN_SPACES_BY_ID, patch(set_space_disabled))
        .route(ep::ADMIN_SPACES_BY_ID_DOMAIN, put(set_space_custom_domain))
        .route(ep::ADMIN_SPACES_BY_ID_RESTORE, post(restore_space))
        .route(
            ep::ADMIN_SPACES_IMPORT,
            post(super::space_import::import_space),
        )
        .route(ep::ADMIN_SPACES_RELEASE_ADDRESS, post(release_address))
        .fallback(get(static_file));
    router.with_state((Arc::clone(&hosting.cp), Arc::downgrade(hosting)))
}

/// Applies the layers every root-domain route shares, in one place.
pub(crate) fn with_common_layers(router: Router) -> Router {
    let router = router.layer(axum::middleware::from_fn(no_store_api));
    // The lock-order handler exists only under this cfg; a release build
    // cannot install it and stays on the direct request path.
    #[cfg(any(debug_assertions, test, feature = "test-support"))]
    let router = router.layer(axum::middleware::from_fn(lock_order_root));
    router
}

async fn setup(
    LiveHosting(hosting): LiveHosting,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<SetupRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    if request.password.len() < neha_host::password::MIN_PASSWORD_BYTES {
        return Err(HostApiError::password_too_short());
    }
    if hosting.cp.single_origin() && hosting.cp.accounts().has_accounts().await? {
        let identifier = if hosting.cp.policy.security.require_email {
            request.email.as_deref()
        } else {
            request.username.as_deref()
        }
        .ok_or_else(|| {
            HostApiError::invalid(if hosting.cp.policy.security.require_email {
                "enter your email address"
            } else {
                "enter your username"
            })
        })?;
        let source = hosting.cp.client_ip(source.ip(), &method, &uri, &headers);
        let Some(result) = hosting
            .cp
            .login(
                source,
                identifier,
                &request.password,
                SessionClient::new("browser", ""),
            )
            .await?
        else {
            return Err(HostApiError::unauthorized(
                if hosting.cp.policy.security.require_email {
                    "the email or password is not correct"
                } else {
                    "the username or password is not correct"
                },
            ));
        };
        let (account, token) = match result {
            HostLogin::Session { account, token } => (account, token),
            HostLogin::Authenticator { challenge } => {
                return Ok(Json(json!({
                    "authenticator_required": true,
                    "totp_required": true,
                    "challenge": challenge,
                }))
                .into_response());
            }
        };
        hosting.ensure_default_space(&account).await?;
        let mut response = Json(account_json(&account)).into_response();
        set_cookie(&mut response, hosting.cp.session_cookie(&headers, &token));
        return Ok(response);
    }
    let (account, token) = hosting
        .cp
        .setup_operator(
            &request.token,
            request.email.as_deref(),
            request.username.as_deref(),
            request.display_name.as_deref().unwrap_or_default(),
            &request.password,
        )
        .await?;
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.cp.session_cookie(&headers, &token));
    Ok(response)
}

/// Refuses a passwordless Desktop route that did not arrive directly on loopback.
///
/// Every Desktop-only route requires all of: the Desktop-managed Local flag,
/// a Local single-Space policy without email, and a direct loopback request
/// naming this deployment's own Local origin with no proxy forwarding marker.
/// A Hosted Deployment, a bare `neha serve`, or a request relayed by a proxy
/// gets `403` before any token, ticket, or code is read.
fn require_desktop_local(
    hosting: &DeploymentRuntime,
    peer: IpAddr,
    headers: &HeaderMap,
) -> Result<(), HostApiError> {
    if !hosting.desktop_local_auth()
        || hosting.cp.proxy.deployment() != DeploymentMode::Local
        || hosting.cp.policy.security.require_email
        || !hosting.cp.single_origin()
        || !hosting.cp.is_direct_loopback(peer, headers)
    {
        return Err(HostApiError::forbidden(
            "the Desktop Local route is available only on this machine",
        ));
    }
    Ok(())
}

/// Refuses a non-Desktop, non-Local, proxied, or foreign request before any
/// body parser or session extractor can answer for it.
///
/// Keeping this in an extractor that runs first means a flag-off or Hosted
/// deployment answers `403` even when the request has malformed JSON or no
/// Host Session, instead of leaking `400`/`401` from a later extractor.
struct DesktopLocal;

impl FromRequestParts<SpaceState> for DesktopLocal {
    type Rejection = HostApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &SpaceState,
    ) -> Result<Self, Self::Rejection> {
        let hosting = state
            .1
            .upgrade()
            .ok_or_else(|| HostApiError::service_unavailable("the deployment is shutting down"))?;
        if parts
            .extensions
            .get::<neha_net::peer::PeerTransport>()
            .is_some()
        {
            return Err(HostApiError::forbidden(
                "the Desktop Local route is available only on this machine",
            ));
        }
        let peer = parts
            .extensions
            .get::<ConnectInfo<std::net::SocketAddr>>()
            .map(|ConnectInfo(address)| address.ip())
            .ok_or_else(|| {
                HostApiError::forbidden("the Desktop Local route is available only on this machine")
            })?;
        require_origin(&parts.headers, &state.0)?;
        require_desktop_local(&hosting, peer, &parts.headers)?;
        Ok(Self)
    }
}

/// Creates the passwordless Local Owner from the one-time setup token.
async fn setup_desktop(
    LiveHosting(hosting): LiveHosting,
    _desktop: DesktopLocal,
    headers: HeaderMap,
    Json(request): Json<DesktopSetupRequest>,
) -> Result<Response, HostApiError> {
    let (account, token) = hosting
        .cp
        .setup_local_desktop_operator(
            &request.token,
            &request.username,
            request.display_name.as_deref().unwrap_or_default(),
            request.space_name.as_deref(),
        )
        .await?;
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.cp.session_cookie(&headers, &token));
    Ok(response)
}

/// Redeems one one-use Desktop session ticket for a fresh Host Session.
async fn redeem_desktop_session(
    LiveHosting(hosting): LiveHosting,
    _desktop: DesktopLocal,
    headers: HeaderMap,
    Json(request): Json<DesktopSessionRequest>,
) -> Result<Response, HostApiError> {
    let (account, token) = hosting
        .cp
        .redeem_desktop_session_ticket(&request.ticket)
        .await?;
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.cp.session_cookie(&headers, &token));
    Ok(response)
}

/// Mints one short-lived one-use code that signs the system browser in.
async fn create_browser_handoff(
    LiveHosting(hosting): LiveHosting,
    _desktop: DesktopLocal,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    let handoff = hosting.cp.create_browser_handoff(&authed.account).await?;
    Ok(Json(json!({
        "code": handoff.code,
        "expires_in": handoff.expires_in,
    })))
}

/// Redeems one browser handoff code into a browser Host Session.
async fn redeem_browser_handoff(
    LiveHosting(hosting): LiveHosting,
    _desktop: DesktopLocal,
    headers: HeaderMap,
    Json(request): Json<BrowserHandoffRequest>,
) -> Result<Response, HostApiError> {
    let (account, token) = hosting.cp.redeem_browser_handoff(&request.code).await?;
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.cp.session_cookie(&headers, &token));
    Ok(response)
}

/// Issues a fresh relay grant to the paired device the request arrived from.
///
/// [`DirectPeerAuth`] has already proved that the device is an active peer
/// of this Space and authenticated as the identity it was paired for. A
/// deployment whose relay uses a static token answers `204`: the device keeps
/// the token it paired with.
async fn renew_direct_grant(
    LiveHosting(hosting): LiveHosting,
    peer: DirectPeerAuth,
) -> Result<Response, HostApiError> {
    let Some(grant) = hosting.cp.direct_renew_grant().await? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    tracing::info!(
        target: "neha::direct",
        peer = %neha_p2p::slug16_of(peer.endpoint),
        expires_at = grant.expires_at,
        "a paired device renewed its relay grant"
    );
    Ok(Json(DirectRenewGrantResponse {
        relay_token: grant.relay_token,
        expires_at: grant.expires_at,
    })
    .into_response())
}

async fn set_space_disabled(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetSpaceDisabledRequest>,
) -> Result<Json<AdminSpaceView>, HostApiError> {
    require_admin_origin(&headers, &hosting.cp)?;
    hosting.cp.reject_single_origin_mutation()?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let space = hosting
        .set_space_disabled(&authed.account, id, request.disabled)
        .await?;
    let owner = hosting
        .cp
        .accounts()
        .account(space.owner_account_id)
        .await?
        .ok_or(HostingError::NotFound("no such Account"))?;
    Ok(Json(admin_space_json(
        &hosting.cp,
        &space,
        owner
            .email
            .as_deref()
            .or(owner.username.as_deref())
            .unwrap_or_default(),
    )))
}

async fn set_space_custom_domain(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetSpaceDomainRequest>,
) -> Result<Json<AdminSpaceView>, HostApiError> {
    require_admin_origin(&headers, &hosting.cp)?;
    hosting.cp.reject_single_origin_mutation()?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let space = hosting
        .set_space_custom_host(&authed.account, id, request.custom_host.as_deref())
        .await?;
    let owner = hosting
        .cp
        .accounts()
        .account(space.owner_account_id)
        .await?
        .ok_or(HostingError::NotFound("no such Account"))?;
    Ok(Json(admin_space_json(
        &hosting.cp,
        &space,
        owner
            .email
            .as_deref()
            .or(owner.username.as_deref())
            .unwrap_or_default(),
    )))
}

async fn restore_space(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.restore_deleted_space(&authed.account, id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn release_address(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<ReleaseAddressRequest>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting.cp)?;
    hosting
        .cp
        .release_sealed_address(&authed.account, &request.address)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn spaces(
    LiveHosting(hosting): LiveHosting,
    authed: HostAuthed,
) -> Result<Json<SpacesResponse>, HostApiError> {
    let mut spaces = hosting
        .cp
        .spaces()
        .spaces_for_account(authed.account.id)
        .await?;
    hosting.sync_spaces_batch(&mut spaces).await?;
    let mut views = Vec::with_capacity(spaces.len());
    for space in spaces {
        let role = hosting
            .cp
            .spaces()
            .space_role(space.id, authed.account.id)
            .await?;
        views.push(hosting.cp.space_view(space, role));
    }
    let suggested_address =
        if !hosting.cp.single_origin() && views.is_empty() && authed.account.space_quota > 0 {
            let known = hosting.cp.spaces().addresses().await?;
            Some(neha_host::control_plane::address::suggest_for_account(
                &authed.account.display_name,
                authed.account.email.as_deref(),
                |candidate| known.iter().any(|address| address == candidate),
            ))
        } else {
            None
        };
    Ok(Json(SpacesResponse {
        spaces: views,
        suggested_address,
    }))
}

async fn create_space(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<CreateSpaceRequest>,
) -> Result<Json<CreatedSpaceResponse>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let space = hosting
        .create_space_with_host(
            &authed.account,
            &request.name,
            request.address.as_deref(),
            request.custom_host.as_deref(),
        )
        .await?;
    Ok(Json(CreatedSpaceResponse { space }))
}

async fn rename_space(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<RenameSpaceRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting
        .rename_space(&authed.account, id, &request.name)
        .await?;
    Ok(Json(json!({"renamed": true})))
}

async fn enter(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Result<Json<UrlResponse>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    // An absent body and `{}` both mean the Space root; a client that predates
    // the destination field keeps the URL it always got.
    let request = if body.is_empty() {
        EnterSpaceRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| HostApiError::invalid("the enter request is not valid"))?
    };
    let url = hosting
        .enter_space_to(
            &authed.account,
            &authed.session,
            id,
            request.display_name.as_deref(),
            request.destination,
            None,
        )
        .await?;
    Ok(Json(UrlResponse { url }))
}

async fn leave_impact(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<neha_space::commands::plane::DepartureImpact>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let impact = hosting.leave_impact(&authed.account, id).await?;
    Ok(Json(impact))
}

async fn leave(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.leave_space(&authed.account, id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn delete_space(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DeleteSpaceRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting
        .delete_space(&authed.account, id, &request.name)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn static_file(
    LiveHosting(hosting): LiveHosting,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(configured) = hosting.cp.ui() else {
        return HostApiError::not_found("no browser client is configured").into_response();
    };
    let Ok(root) = tokio::fs::canonicalize(configured).await else {
        return HostApiError::not_found("the browser client is missing").into_response();
    };
    // A trailing slash names the same page, so `/console.html/` and
    // `/host.html/` resolve like their unslashed spellings on every
    // deployment.
    let requested = uri.path().trim_start_matches('/').trim_end_matches('/');
    let single_origin = hosting.cp.single_origin();
    let hosted = hosting.cp.proxy.deployment() != neha_space::config::DeploymentMode::Local;
    // The Console owns `/console*` and the top-level pages it absorbed. The
    // shared router predicate accepts the trailing-slash spellings too, so
    // both sides classify the same paths.
    let console_shell = hosted && neha::routing::is_console_path(uri.path());
    let serve_host_shell = !single_origin || console_shell;
    let requested = if console_shell {
        PathBuf::from("console.html")
    } else if !hosted && (requested == "console.html" || requested == "host.html") {
        // A Local Deployment has no Console: a bookmark to its entry file still
        // opens the Space shell, which normalizes the address to `/`.
        PathBuf::from("index.html")
    } else if requested.is_empty()
        || matches!(
            requested,
            "setup" | "login" | "invite" | "space-invite" | "device" | "reset"
        )
    {
        PathBuf::from(if single_origin {
            "index.html"
        } else {
            "console.html"
        })
    } else {
        PathBuf::from(requested)
    };
    if requested.is_absolute()
        || requested
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return HostApiError::not_found("no such file").into_response();
    }
    let target = root.join(&requested);
    let target = match tokio::fs::canonicalize(&target).await {
        Ok(target) if target.starts_with(&root) && target.is_file() => target,
        _ if requested.extension().is_some() => {
            return HostApiError::not_found("no such file").into_response();
        }
        _ => match tokio::fs::canonicalize(root.join(if serve_host_shell {
            "console.html"
        } else {
            "index.html"
        }))
        .await
        {
            Ok(index) if index.starts_with(&root) && index.is_file() => index,
            _ => return HostApiError::not_found("the browser client is missing").into_response(),
        },
    };
    let Ok(bytes) = tokio::fs::read(&target).await else {
        return HostApiError::not_found("no such file").into_response();
    };
    let content_type = content_type(&target);
    let entry_point = target.file_name().is_some_and(|name| name == "index.html");
    let manifest = target
        .file_name()
        .is_some_and(|name| name == "manifest.webmanifest");
    let cache = if !serve_host_shell && (entry_point || manifest) {
        // The Local shell and manifest name the signed-in Space, so a shared
        // cache must never hand one visitor's answer to another even before
        // the first Space exists.
        "private, no-cache"
    } else {
        neha_space::server::client_cache_control(&root, &target)
    };
    let etag = neha_space::server::content_etag(&bytes);
    let mut response = if neha_space::server::etag_matches(&headers, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(CONTENT_TYPE, content_type)], bytes).into_response()
    };
    response
        .headers_mut()
        .insert(axum::http::header::ETAG, etag);
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static(cache));
    if !serve_host_shell && (entry_point || manifest) {
        response
            .headers_mut()
            .insert(axum::http::header::VARY, HeaderValue::from_static("Cookie"));
    }
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or(&hosting.cp.config.domain);
    let hsts = hosting
        .cp
        .external_origin()
        .is_some_and(|external| neha_space::server::same_authority(external, host, "https"))
        || hosting.cp.config.origin.starts_with("https://");
    if !serve_host_shell {
        neha_space::server::add_space_security_headers(
            &mut response,
            Some(if hsts {
                hosting
                    .cp
                    .external_origin()
                    .unwrap_or(&hosting.cp.config.origin)
            } else {
                &hosting.cp.config.origin
            }),
            hsts,
            host,
        );
        return response;
    }
    // The Console shell positions popovers and applies Solid's style prop
    // through CSSOM property writes, which CSP does not gate; it never writes
    // an inline style attribute or a <style> block, so style-src stays strict.
    response.headers_mut().insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; \
             form-action 'self'; script-src 'self'; style-src 'self'; \
             img-src 'self' data:; font-src 'self'; manifest-src 'self'; worker-src 'none'; \
             connect-src 'self'",
        ),
    );
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        "referrer-policy",
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    response
        .headers_mut()
        .insert("x-frame-options", HeaderValue::from_static("DENY"));
    if hsts {
        response.headers_mut().insert(
            "strict-transport-security",
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    response
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") | Some("map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Keeps account, invitation, and Member data out of shared HTTP caches.
async fn no_store_api(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let host_api = request.uri().path().starts_with("/api/host/");
    let mut response = next.run(request).await;
    if host_api {
        response
            .headers_mut()
            .insert("cache-control", HeaderValue::from_static("no-store"));
    }
    response
}

/// Seeds the debug lock-order root for one Hosting request.
///
/// A Hosting handler may open a Space in-process and take its command-plane
/// locks; the request task enters the root so those acquisitions are checked.
/// It is compiled only in debug and test builds, so a release request pays no
/// layer for a stack that is compiled out. A task the handler spawns does not
/// inherit the root and seeds itself.
#[cfg(any(debug_assertions, test, feature = "test-support"))]
async fn lock_order_root(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    neha_space::commands::command_root(next.run(request)).await
}

#[derive(Deserialize)]
struct SetupRequest {
    token: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    password: String,
}

/// The Desktop main process's body for passwordless Local setup.
#[derive(Deserialize)]
struct DesktopSetupRequest {
    token: String,
    username: String,
    #[serde(default)]
    display_name: Option<String>,
    /// The computer's own name, sent by the Desktop main process. A Local
    /// deployment uses it to name the first Space; Hosted ones ignore it.
    #[serde(default)]
    space_name: Option<String>,
}

impl std::fmt::Debug for DesktopSetupRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopSetupRequest")
            // The setup token is a way in and never belongs in a log line.
            .field("token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

/// The Desktop main process's body when restoring a session.
#[derive(Deserialize)]
struct DesktopSessionRequest {
    ticket: String,
}

impl std::fmt::Debug for DesktopSessionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopSessionRequest")
            // The ticket is a one-time credential and never belongs in a log line.
            .field("ticket", &"<redacted>")
            .finish()
    }
}

/// The browser's body when redeeming a handoff code.
#[derive(Deserialize)]
struct BrowserHandoffRequest {
    code: String,
}

impl std::fmt::Debug for BrowserHandoffRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserHandoffRequest")
            // The code is a one-time credential and never belongs in a log line.
            .field("code", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
struct CreateSpaceRequest {
    name: String,
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    custom_host: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetSpaceDomainRequest {
    #[serde(deserialize_with = "deserialize_required_option")]
    custom_host: Option<String>,
}

fn deserialize_required_option<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer)
}

#[derive(Deserialize)]
struct RenameSpaceRequest {
    name: String,
}

#[derive(Deserialize)]
struct ReleaseAddressRequest {
    address: String,
}

#[derive(Deserialize)]
struct DeleteSpaceRequest {
    name: String,
}
