//! The Space-lifecycle half of the root-domain surface: creating, entering,
//! listing, renaming, freezing, restoring, leaving, and inviting into Spaces.
//!
//! These handlers need the live DeploymentRuntime; the account and directory
//! endpoints live in the sibling Control Plane routes.

use axum::body::Bytes;
use axum::extract::{ConnectInfo, OriginalUri, Path as AxumPath, State};
use axum::http::Uri;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, patch, post};
use neha::id::Id;
use neha_host_api::routes::EnterSpaceRequest;
use serde::Deserialize;
use serde_json::{Value, json};

use std::path::Component;

use super::routes::*;
use super::*;

/// The Space-lifecycle router's state answers the shared Host Session question
/// through its Control Plane. This adapter lives on the runtime side so the
/// Control Plane routes never name the runtime type.
impl HostState for Arc<DeploymentRuntime> {
    fn control_plane(&self) -> &ControlPlane {
        &self.cp
    }
}

pub(crate) fn router(hosting: Arc<DeploymentRuntime>) -> Router {
    let router = Router::new()
        .route("/api/host/setup", post(setup))
        .route("/api/host/spaces", get(spaces).post(create_space))
        .route("/api/host/spaces/{id}", patch(rename_space))
        .route("/api/host/spaces/{id}/enter", post(enter))
        .route("/api/host/spaces/{id}/leave", post(leave))
        .route("/api/host/spaces/{id}/leave-impact", get(leave_impact))
        .route("/api/host/spaces/{id}/members", get(list_space_members))
        .route(
            "/api/host/spaces/{id}/members/{account_id}/remove",
            post(remove_space_member),
        )
        .route(
            "/api/host/spaces/{id}/members/{account_id}/remove-impact",
            get(remove_impact),
        )
        .route("/api/host/spaces/{id}/delete", post(delete_space))
        .route(
            "/api/host/spaces/{id}/invitations",
            post(create_space_invitation),
        )
        .route(
            "/api/host/spaces/{id}/space-invitations",
            get(list_space_invitations),
        )
        .route(
            "/api/host/spaces/{id}/space-invitations/{invitation_id}/revoke",
            post(revoke_space_invitation),
        )
        .route("/api/host/admin/spaces/{id}", patch(set_space_disabled))
        .route("/api/host/admin/spaces/{id}/restore", post(restore_space))
        .route(
            "/api/host/admin/spaces/release-address",
            post(release_address),
        )
        .fallback(get(static_file));
    router.with_state(hosting)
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
    State(hosting): State<Arc<DeploymentRuntime>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<SetupRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    if request.password.len() < crate::password::MIN_PASSWORD_BYTES {
        return Err(HostApiError::password_too_short());
    }
    if hosting.cp.single_origin() && hosting.cp.store().has_accounts().await? {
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
                return Ok(
                    Json(json!({"totp_required": true, "challenge": challenge})).into_response()
                );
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

async fn set_space_disabled(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetDisabledRequest>,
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
        .store()
        .account(space.owner_account_id)
        .await?
        .ok_or(HostingError::NotFound("no such Account"))?;
    Ok(Json(admin_space_json(
        &space,
        owner
            .email
            .as_deref()
            .or(owner.username.as_deref())
            .unwrap_or_default(),
    )))
}

async fn restore_space(
    State(hosting): State<Arc<DeploymentRuntime>>,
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
    State(hosting): State<Arc<DeploymentRuntime>>,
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
    State(hosting): State<Arc<DeploymentRuntime>>,
    authed: HostAuthed,
) -> Result<Json<SpacesResponse>, HostApiError> {
    let mut spaces = hosting
        .cp
        .store()
        .spaces_for_account(authed.account.id)
        .await?;
    hosting.sync_spaces_batch(&mut spaces).await?;
    let mut views = Vec::with_capacity(spaces.len());
    for space in spaces {
        let role = hosting
            .cp
            .store()
            .space_role(space.id, authed.account.id)
            .await?;
        views.push(SpaceView {
            url: hosting.cp.shared_space_origin(&space.address),
            role,
            space,
        });
    }
    Ok(Json(SpacesResponse { spaces: views }))
}

async fn create_space(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<CreateSpaceRequest>,
) -> Result<Json<CreatedSpaceResponse>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let space = hosting
        .create_space(&authed.account, &request.name, request.address.as_deref())
        .await?;
    Ok(Json(CreatedSpaceResponse { space }))
}

async fn rename_space(
    State(hosting): State<Arc<DeploymentRuntime>>,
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
    State(hosting): State<Arc<DeploymentRuntime>>,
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
            None,
            request.destination,
        )
        .await?;
    Ok(Json(UrlResponse { url }))
}

async fn leave_impact(
    State(hosting): State<Arc<DeploymentRuntime>>,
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

async fn remove_impact(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, account_id)): AxumPath<(String, String)>,
) -> Result<Json<neha_space::commands::plane::DepartureImpact>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let target: Id = account_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Member"))?;
    let impact = hosting.remove_impact(&authed.account, id, target).await?;
    Ok(Json(impact))
}

async fn leave(
    State(hosting): State<Arc<DeploymentRuntime>>,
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

async fn list_space_members(
    State(hosting): State<Arc<DeploymentRuntime>>,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<HostSpaceMembersResponse>, HostApiError> {
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let members = hosting.space_members(&authed.account, id).await?;
    let members = members
        .into_iter()
        .map(|member| HostSpaceMemberView {
            account_id: member.account_id,
            email: member.email,
            username: member.username,
            display_name: member.display_name,
            role: member.role,
            joined_at: member.joined_at,
            has_authenticator: member.has_authenticator,
        })
        .collect();
    Ok(Json(HostSpaceMembersResponse { members }))
}

async fn remove_space_member(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, account_id)): AxumPath<(String, String)>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let account_id: Id = account_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Member"))?;
    hosting
        .remove_space_member(&authed.account, id, account_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn delete_space(
    State(hosting): State<Arc<DeploymentRuntime>>,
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

async fn create_space_invitation(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    body: axum::body::Bytes,
) -> Result<Json<CreatedSpaceInvitation>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let (label, max_uses) = if body.is_empty() {
        (None, DEFAULT_SPACE_INVITATION_MAX_USES)
    } else {
        let parsed = serde_json::from_slice::<CreateSpaceInvitationRequest>(&body)
            .map_err(|_| HostApiError::invalid("invalid JSON body"))?;
        (
            parsed.label,
            parsed.max_uses.unwrap_or(DEFAULT_SPACE_INVITATION_MAX_USES),
        )
    };
    let (url, invitation) = hosting
        .cp
        .create_space_invitation(&authed.account, id, label.as_deref(), max_uses)
        .await?;
    Ok(Json(CreatedSpaceInvitation { url, invitation }))
}

async fn list_space_invitations(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<SpaceInvitationsResponse>, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let invitations = hosting
        .cp
        .list_space_invitations(&authed.account, id)
        .await?;
    Ok(Json(SpaceInvitationsResponse { invitations }))
}

async fn revoke_space_invitation(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, invitation_id)): AxumPath<(String, String)>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting.cp)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let invitation_id: Id = invitation_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such invitation"))?;
    hosting.sync_space_id(id).await?;
    hosting
        .cp
        .revoke_space_invitation(&authed.account, id, invitation_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn static_file(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(configured) = hosting.cp.ui() else {
        return HostApiError::not_found("no browser client is configured").into_response();
    };
    let Ok(root) = tokio::fs::canonicalize(configured).await else {
        return HostApiError::not_found("the browser client is missing").into_response();
    };
    let requested = uri.path().trim_start_matches('/');
    let single_origin = hosting.cp.single_origin();
    let hosted = hosting.cp.proxy.deployment() != neha_space::config::DeploymentMode::Local;
    // The Console owns `/console*` and the top-level pages it absorbed. A
    // trailing slash names the same page, so compare without it; the empty
    // path a bare `/` leaves behind matches nothing.
    let console_shell = hosted && neha::routing::is_console_path(uri.path().trim_end_matches('/'));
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
            "setup" | "login" | "invite" | "space-invite" | "admin" | "device" | "reset"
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
    let cache = if !serve_host_shell {
        neha_space::server::client_cache_control(&root, &target)
    } else if target
        .strip_prefix(&root)
        .is_ok_and(|relative| relative.starts_with("assets"))
    {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut response = ([(CONTENT_TYPE, content_type)], bytes).into_response();
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static(cache));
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
    response.headers_mut().insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; \
             form-action 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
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
    let api = request.uri().path().starts_with("/api/host/");
    let mut response = next.run(request).await;
    if api {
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

#[derive(Deserialize)]
struct CreateSpaceRequest {
    name: String,
    #[serde(default)]
    address: Option<String>,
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
struct CreateSpaceInvitationRequest {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    max_uses: Option<u32>,
}

#[derive(Deserialize)]
struct DeleteSpaceRequest {
    name: String,
}
