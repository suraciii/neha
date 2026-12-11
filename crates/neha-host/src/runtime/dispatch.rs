//! Top-level HTTP/WebSocket request routing between Control Plane routes and
//! active Space runtimes.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::header::HOST;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use tower::ServiceExt as _;

use crate::types::{HostingError, Role};

use super::*;

impl DeploymentRuntime {
    /// Returns the root domain's router: Control Plane endpoints plus the
    /// Space-lifecycle endpoints that need this runtime.
    pub(crate) fn router(self: &Arc<Self>) -> Router {
        space_routes::with_common_layers(
            routes::router(Arc::clone(&self.cp)).merge(space_routes::router(Arc::clone(self))),
        )
    }

    /// Returns the router that dispatches the root domain and its Spaces.
    pub(super) fn deployment_router(self: &Arc<Self>) -> Router {
        Router::new()
            .fallback(Self::dispatch)
            .with_state(Arc::clone(self))
    }

    /// The explicit readiness answer before the default Space exists.
    fn setup_required_response() -> Response {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; charset=utf-8",
            )],
            "setup required",
        )
            .into_response()
    }

    async fn dispatch(
        State(hosting): State<Arc<Hosting>>,
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        request: Request<Body>,
    ) -> Response {
        let path = request.uri().path();
        if path == "/internal" || path.starts_with("/internal/") {
            // The internal control surface exists only on Cluster Space Pods,
            // behind the signed Gateway. A Local or Standalone deployment has
            // no Gateway in front of it and applies its owner's control
            // in-process, so the routes are absent rather than reachable by
            // any loopback request.
            if hosting.role == Role::Host || !hosting.cp.proxy.deployment().is_cluster() {
                return StatusCode::NOT_FOUND.into_response();
            }
            let allowed = hosting.cp.proxy.internal_allowed(
                peer.ip(),
                request.method(),
                request.uri(),
                request.headers(),
            );
            if !allowed {
                return StatusCode::FORBIDDEN.into_response();
            }
            if request.method() == axum::http::Method::POST
                && let Some(id) = request
                    .uri()
                    .path()
                    .strip_prefix("/internal/spaces/")
                    .and_then(|path| path.strip_suffix("/wake"))
            {
                let Ok(id) = id.parse::<Id>() else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                tracing::info!(
                    target: "neha::cluster",
                    event = "cluster.wake.received",
                    space = %id,
                    "a Space Pod received an internal wake request"
                );
                return match hosting.wake_space_local(id).await {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(HostingError::OwnerMoved) => hosting.owner_moved_response(id).await,
                    Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
            }
            if request.method() == axum::http::Method::POST
                && let Some(id) = request
                    .uri()
                    .path()
                    .strip_prefix("/internal/spaces/")
                    .and_then(|path| path.strip_suffix("/unfreeze"))
            {
                let Ok(id) = id.parse::<Id>() else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                return match hosting.unfreeze_space_local(id).await {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(HostingError::OwnerMoved) => hosting.owner_moved_response(id).await,
                    Err(HostingError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
                    Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
            }
            return hosting.handle_control_request(request).await;
        }
        let Some(host) = request
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let host_name = host.split(':').next().unwrap_or(&host);
        let is_head = request.method() == axum::http::Method::HEAD;
        let is_pod_probe = matches!(
            *request.method(),
            axum::http::Method::GET | axum::http::Method::HEAD
        ) && matches!(path, "/healthz" | "/readyz");
        let is_ip_host = is_ip_authority(&host);
        if let AddressMode::SingleOrigin { default_address } = &hosting.cp.policy.address_mode {
            let Ok(origin) = reqwest::Url::parse(&hosting.cp.config.origin) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            let external_host = hosting.cp.external_origin().is_some_and(|external| {
                neha_space::server::same_authority(external, &host, "https")
            });
            let matches_origin = single_origin_host(&host, &origin) || external_host;
            if is_pod_probe && (matches_origin || is_ip_host) {
                return hosting.pod_health_response(path == "/readyz", is_head);
            }
            if !matches_origin {
                let local_redirect = !hosting.cp.policy.security.require_email
                    && origin.scheme() == "http"
                    && origin.host_str() == Some(local_domain(&hosting.cp.config.root).as_str())
                    && neha_space::server::loopback_host(&host);
                if local_redirect {
                    let path = request
                        .uri()
                        .path_and_query()
                        .map_or_else(|| "/".to_owned(), |value| value.as_str().to_owned());
                    let location =
                        format!("{}{}", hosting.cp.config.origin.trim_end_matches('/'), path);
                    return (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(axum::http::header::LOCATION, location)],
                    )
                        .into_response();
                }
                return StatusCode::NOT_FOUND.into_response();
            }
            let space_metrics = path == "/metrics"
                && (hosting.role == Role::Space || !hosting.cp.proxy.deployment().is_cluster());
            let host_plane = path == "/api/host"
                || path.starts_with("/api/host/")
                || (path == "/metrics" && !space_metrics);
            if host_plane {
                if hosting.role == Role::Space {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let is_api = path == "/api" || path.starts_with("/api/");
            if hosting.role == Role::Host {
                if is_api {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let default = match hosting.cp.store.space_by_address(default_address).await {
                Ok(Some(space)) => space,
                Ok(None) => {
                    if path == "/metrics" {
                        return Self::setup_required_response();
                    }
                    if path == "/api" || path.starts_with("/api/") {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    return match hosting.router().oneshot(request).await {
                        Ok(response) => response,
                        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    };
                }
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
            let active = default.deleted_at.is_none() && default.status == "active";
            if !active && path == "/metrics" {
                return Self::setup_required_response();
            }
            if !active && is_api {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if !active {
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let runtime = match hosting.space(default_address).await {
                Ok(runtime) => runtime,
                Err(status) => {
                    if status == StatusCode::MISDIRECTED_REQUEST {
                        return hosting.owner_moved_response(default.id).await;
                    }
                    return status.into_response();
                }
            };
            return match runtime.router().oneshot(request).await {
                Ok(response) => {
                    if response.status() == StatusCode::SERVICE_UNAVAILABLE
                        && runtime.is_draining_store_closed()
                        && !hosting.pod_is_fenced()
                        && hosting.wait_for_draining_close(&runtime).await
                            == StatusCode::MISDIRECTED_REQUEST
                    {
                        return hosting.owner_moved_response(default.id).await;
                    }
                    response
                }
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        if is_pod_probe && (host_name == hosting.cp.config.domain || is_ip_host) {
            return hosting.pod_health_response(path == "/readyz", is_head);
        }
        if host_name == hosting.cp.config.domain {
            if hosting.role == Role::Space {
                return StatusCode::NOT_FOUND.into_response();
            }
            return match hosting.router().oneshot(request).await {
                Ok(response) => response,
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        let suffix = format!(".{}", hosting.cp.config.domain);
        let Some(address) = host_name.strip_suffix(&suffix) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if hosting.role == Role::Host {
            #[cfg(feature = "postgres")]
            {
                let space = match hosting.cp.store.space_by_address(address).await {
                    Ok(space) => space,
                    Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
                let owner = if let Some(space) = space.as_ref() {
                    hosting.owner_address(space.id).await
                } else {
                    None
                };
                return if space.is_some() {
                    // A known Owner moves the request there; a Space that was
                    // just released answers bare 421 until the new Owner
                    // claims it, never 503.
                    Self::owner_moved_response_with(owner)
                } else {
                    StatusCode::NOT_FOUND.into_response()
                };
            }
            #[cfg(not(feature = "postgres"))]
            return StatusCode::NOT_FOUND.into_response();
        }
        let runtime = match hosting.space(address).await {
            Ok(runtime) => runtime,
            Err(status) => {
                #[cfg(feature = "postgres")]
                if status == StatusCode::MISDIRECTED_REQUEST {
                    let space = match hosting.cp.store.space_by_address(address).await {
                        Ok(space) => space,
                        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    };
                    let owner = if let Some(space) = space.as_ref() {
                        hosting.owner_address(space.id).await
                    } else {
                        None
                    };
                    return Self::owner_moved_response_with(owner);
                }
                return status.into_response();
            }
        };
        match runtime.router().oneshot(request).await {
            Ok(response) => {
                if response.status() == StatusCode::SERVICE_UNAVAILABLE
                    && runtime.is_draining_store_closed()
                    && !hosting.pod_is_fenced()
                    && hosting.wait_for_draining_close(&runtime).await
                        == StatusCode::MISDIRECTED_REQUEST
                {
                    if let Ok(space_id) = runtime.space_id().parse::<Id>() {
                        return hosting.owner_moved_response(space_id).await;
                    }
                    return Self::owner_moved_response_with(None);
                }
                response
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    /// Answers Pod liveness (`/healthz`) and readiness (`/readyz`) uniformly
    /// across all roles (`All`, `Host`, and `Space`).
    ///
    /// Readiness flips to `503` as soon as shutdown starts or a Cluster Space
    /// Pod drains or self-fences, while liveness keeps answering `200` so
    /// in-flight drain can finish cleanly.
    fn pod_health_response(&self, readiness: bool, head: bool) -> Response {
        if readiness && self.cluster_fenced_or_draining() {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        } else if head {
            StatusCode::OK.into_response()
        } else {
            "ok".into_response()
        }
    }

    /// Builds the canonical 421 answer for an internal activation request.
    async fn owner_moved_response(&self, space_id: Id) -> Response {
        #[cfg(feature = "postgres")]
        return Self::owner_moved_response_with(self.owner_address(space_id).await);
        #[cfg(not(feature = "postgres"))]
        {
            let _ = space_id;
            Self::owner_moved_response_with(None)
        }
    }

    /// Builds the standard `421` that moves a Space request to its Owner.
    ///
    /// A known Owner travels in `X-Neha-Owner-Addr`; a Space that was just
    /// released has no Owner yet and answers bare `421`. `503` is never the
    /// fallback here: the Space is not failing, the request is at the wrong
    /// Pod, and the Gateway retries it at the new Owner.
    fn owner_moved_response_with(owner: Option<String>) -> Response {
        match owner {
            Some(address) => (
                StatusCode::MISDIRECTED_REQUEST,
                [(
                    neha::cluster::OWNER_ADDR_HEADER,
                    axum::http::HeaderValue::from_str(&address)
                        .unwrap_or_else(|_| axum::http::HeaderValue::from_static("")),
                )],
            )
                .into_response(),
            None => StatusCode::MISDIRECTED_REQUEST.into_response(),
        }
    }
}

/// Returns whether a `Host` header authority names an IP literal (IPv4 or
/// bracketed IPv6) with an optional valid non-zero port.
fn is_ip_authority(value: &str) -> bool {
    if value.contains('@') {
        return false;
    }
    if let Some(rest) = value.strip_prefix('[') {
        let Some((addr, tail)) = rest.split_once(']') else {
            return false;
        };
        if !tail.is_empty() {
            let Some(port) = tail.strip_prefix(':') else {
                return false;
            };
            if port.parse::<u16>().ok().is_none_or(|port| port == 0) {
                return false;
            }
        }
        return addr.parse::<std::net::Ipv6Addr>().is_ok();
    }
    let (addr, port) = match value.split_once(':') {
        Some((addr, port)) => (addr, Some(port)),
        None => (value, None),
    };
    if let Some(port) = port
        && port.parse::<u16>().ok().is_none_or(|port| port == 0)
    {
        return false;
    }
    addr.parse::<std::net::Ipv4Addr>().is_ok()
}
