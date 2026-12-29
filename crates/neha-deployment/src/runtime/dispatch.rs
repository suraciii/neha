//! Top-level HTTP/WebSocket request routing between Control Plane routes and
//! active Space runtimes.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::header::{HOST, LOCATION, ORIGIN, REFERER};
use axum::http::{HeaderValue, Method, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use neha::routing::{
    RequestTarget, RoutingTopology, classify_request, classify_single_origin_path,
    is_internal_path, is_ip_authority, is_probe_path, normalize_domain,
};
use neha_net::authority::same_authority;
use neha_space::channel::ChannelInbound;
use tower::ServiceExt as _;

#[cfg(feature = "postgres")]
use crate::runtime::control::Owner;
use neha_host::types::HostingError;

use super::*;

/// The largest body one signed internal channel message may carry.
///
/// One message names at most a few attachments; their bytes are downloaded by
/// the Space itself, never carried by the poller's request.
const CHANNEL_INBOUND_BODY_LIMIT: usize = 1024 * 1024;

impl DeploymentRuntime {
    /// Returns the root domain's router: Control Plane endpoints plus the
    /// Space-lifecycle endpoints that need this runtime.
    ///
    /// The router is built once and cloned per request (an `Arc` clone); its
    /// handlers read live runtime and Control Plane state, so the cache stays
    /// valid across configuration and Space changes. It holds `Arc<Self>`,
    /// so teardown clears it through [`DeploymentRuntime::clear_host_router`].
    pub(crate) fn router(self: &Arc<Self>) -> Router {
        let cached = {
            let slot = self
                .host_router
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            slot.clone()
        };
        if let Some(router) = cached {
            return router;
        }
        // Build under the write lock so a teardown that clears the cache and
        // a request that builds one cannot interleave into a cache entry no
        // clear ever observed.
        let mut slot = self
            .host_router
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(router) = slot.as_ref() {
            return router.clone();
        }
        let router = space_routes::with_common_layers(
            routes::router(Arc::clone(&self.cp)).merge(space_routes::router(Arc::clone(self))),
        );
        // A request that raced shutdown must not recreate the cache the
        // teardown just cleared.
        if self.cp.is_shutting_down() {
            return router;
        }
        slot.replace(router.clone());
        router
    }

    /// Returns the router that dispatches the root domain and its Spaces.
    pub(super) fn deployment_router(self: &Arc<Self>) -> Router {
        Router::new()
            .fallback(Self::dispatch)
            .with_state(Arc::clone(self))
    }

    /// Returns the router a paired peer's HTTP/1.1 streams serve.
    ///
    /// The boundary accepts only the canonical peer origin (`https://<slug16>.p2p.neha.invalid`)
    /// and its own `Origin`, then rewrites those headers to the local Space
    /// authority before the normal dispatcher sees them. `neha-p2p` separately
    /// injects a non-loopback `ConnectInfo` and the `PeerTransport` marker, so
    /// local-only routes still refuse the request. Absolute `Location` headers
    /// are rewritten back to the peer origin for the client's local bridge.
    pub(in crate::runtime) fn peer_router(
        self: &Arc<Self>,
        internal_origin: &str,
        peer_origin: &str,
    ) -> Router {
        let router = self.deployment_router();
        let internal_origin = internal_origin.trim_end_matches('/').to_owned();
        let peer_origin = peer_origin.trim_end_matches('/').to_owned();
        let internal_authority = internal_origin.split_once("://").map_or_else(
            || internal_origin.clone(),
            |(_, authority)| authority.to_owned(),
        );
        router.layer(middleware::from_fn(
            move |mut request: Request<Body>, next: Next| {
                let internal_origin = internal_origin.clone();
                let peer_origin = peer_origin.clone();
                let internal_authority = internal_authority.clone();
                async move {
                    let host = request
                        .headers()
                        .get(HOST)
                        .and_then(|value| value.to_str().ok());
                    if !host.is_some_and(|host| same_authority(&peer_origin, host, "https")) {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    let origin = request
                        .headers()
                        .get(ORIGIN)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    if let Some(origin) = &origin
                        && !origin
                            .trim_end_matches('/')
                            .eq_ignore_ascii_case(&peer_origin)
                    {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    let referer = request
                        .headers()
                        .get(REFERER)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    if let Some(referer) = &referer
                        && !(referer == &peer_origin
                            || referer.starts_with(&format!("{peer_origin}/")))
                    {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    if let Ok(value) = HeaderValue::from_str(&internal_authority) {
                        request.headers_mut().insert(HOST, value);
                    }
                    if origin.is_some()
                        && let Ok(value) = HeaderValue::from_str(&internal_origin)
                    {
                        request.headers_mut().insert(ORIGIN, value);
                    }
                    if let Some(referer) = referer
                        && let Some(rest) = referer.strip_prefix(&peer_origin)
                        && let Ok(value) =
                            HeaderValue::from_str(&format!("{internal_origin}{rest}"))
                    {
                        request.headers_mut().insert(REFERER, value);
                    }
                    let mut response = next.run(request).await;
                    if let Some(location) = response
                        .headers()
                        .get(LOCATION)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|location| location.strip_prefix(&internal_origin))
                        .map(|rest| format!("{peer_origin}{rest}"))
                        && let Ok(value) = HeaderValue::from_str(&location)
                    {
                        response.headers_mut().insert(LOCATION, value);
                    }
                    response
                }
            },
        ))
    }

    /// Returns the router a Remote Local Computer's `neha-computer/1` streams
    /// serve: the peer router behind [`computer_peer_path_allowed`], so a
    /// paired Computer reaches the Computer channel and the Bot Shell and
    /// nothing else of the deployment.
    pub(in crate::runtime) fn computer_peer_router(
        self: &Arc<Self>,
        internal_origin: &str,
        peer_origin: &str,
    ) -> Router {
        self.peer_router(internal_origin, peer_origin)
            .layer(middleware::from_fn(
                |request: Request<Body>, next: Next| async move {
                    if computer_peer_path_allowed(request.method(), request.uri().path()) {
                        next.run(request).await
                    } else {
                        StatusCode::FORBIDDEN.into_response()
                    }
                },
            ))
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

    /// Structured JSON `503 Service Unavailable` for Space `/api/*` requests
    /// before initial Owner setup creates the default Space.
    ///
    /// Never includes the one-time setup token.
    fn setup_required_api_response() -> Response {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({
                "error": "setup_required",
                "phase": "awaiting_setup",
                "healthy": true,
                "message": "Deployment is running and waiting for initial Owner setup. Space /api/* routes stay unavailable until setup completes.",
                "next_step": {
                    "actor": "human",
                    "action": "complete_initial_setup",
                    "command": "neha deployment setup-url",
                    "status_endpoint": "/api/host/config",
                },
            })),
        )
            .into_response()
    }

    async fn dispatch(
        State(hosting): State<Arc<Hosting>>,
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        request: Request<Body>,
    ) -> Response {
        let path = request.uri().path();
        if is_internal_path(path) {
            // The internal control surface exists only on Cluster Space Pods,
            // behind the signed Gateway. A Local or Standalone deployment has
            // no Gateway in front of it and applies its owner's control
            // in-process, so the routes are absent rather than reachable by
            // any loopback request.
            if !hosting.placement.serves_internal_control() {
                return StatusCode::NOT_FOUND.into_response();
            }
            return hosting.dispatch_internal(peer, request).await;
        }
        let Some(raw_host) = request
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let host = normalize_domain(raw_host);
        let host_name = normalize_domain(raw_host.split(':').next().unwrap_or(raw_host));
        let host_name = host_name.as_str();
        let is_head = request.method() == axum::http::Method::HEAD;
        let probe = matches!(
            *request.method(),
            axum::http::Method::GET | axum::http::Method::HEAD
        )
        .then(|| is_probe_path(path))
        .flatten();
        let is_ip_host = is_ip_authority(&host);

        // A Space-scoped public snapshot link (`/p/<space_id>/<token>` or
        // `/t/<space_id>/<token>`) names its Space by immutable id, so the
        // Hosting directory resolves it in every non-Local topology,
        // including Cluster SingleOrigin. The Space's own configuration still
        // decides whether this Host is its public origin.
        let public_space = match neha::routing::classify_public_snapshot_path(path) {
            Some(neha::routing::PublicSnapshotPath::Space { space_id, .. }) => Some(space_id),
            _ => None,
        };
        if let Some(space_id) = public_space
            && hosting.placement.hosts_spaces()
        {
            return hosting.dispatch_public_page(space_id, request).await;
        }

        if let AddressMode::SingleOrigin { default_address } = &hosting.cp.policy.address_mode {
            let Ok(origin) = reqwest::Url::parse(&hosting.cp.config.origin) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            let external_host = hosting.cp.external_origin().is_some_and(|external| {
                neha_space::server::same_authority(external, &host, "https")
            });
            let matches_origin = single_origin_host(&host, &origin) || external_host;
            if let Some(readiness) = probe
                && (matches_origin || is_ip_host)
            {
                return hosting.pod_health_response(readiness, is_head);
            }
            if !matches_origin {
                // A public snapshot or temporary chat link lives on its own
                // configured origin, not the signed-in Space origin. Only
                // `/p/`, `/t/`, and `/c/` reach the Space; its guard still
                // requires the exact shared Host and refuses every other route
                // on that origin.
                // The single-token link belongs to a Standalone SingleOrigin
                // deployment. A Cluster uses the Space-scoped link handled
                // above, so its public origin never answers an ambiguous
                // `/p/<token>`, `/t/<token>`, or `/c/<token>` path to the
                // default Space.
                if (path.starts_with("/p/") || path.starts_with("/t/") || path.starts_with("/c/"))
                    && hosting.placement.hosts_spaces()
                    && !hosting.cp.proxy.deployment().is_cluster()
                {
                    return hosting
                        .dispatch_single_origin_space(default_address, false, false, true, request)
                        .await;
                }
                let local_redirect = hosting.cp.proxy.deployment()
                    == neha::deployment::DeploymentMode::Local
                    && !hosting.cp.policy.security.require_email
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
            return match classify_single_origin_path(default_address, path) {
                RequestTarget::HostPlane => {
                    if !hosting.placement.serves_host_plane() {
                        StatusCode::NOT_FOUND.into_response()
                    } else {
                        hosting.oneshot_host(request).await
                    }
                }
                RequestTarget::SingleOriginMetrics => {
                    if !hosting.placement.serves_space_metrics() {
                        if !hosting.placement.serves_host_plane() {
                            StatusCode::NOT_FOUND.into_response()
                        } else {
                            hosting.oneshot_host(request).await
                        }
                    } else {
                        hosting
                            .dispatch_single_origin_space(
                                default_address,
                                false,
                                true,
                                false,
                                request,
                            )
                            .await
                    }
                }
                RequestTarget::SingleOriginSpace { address, is_api } => {
                    if !hosting.placement.hosts_spaces() {
                        if is_api {
                            StatusCode::NOT_FOUND.into_response()
                        } else {
                            hosting.oneshot_host(request).await
                        }
                    } else {
                        hosting
                            .dispatch_single_origin_space(address, is_api, false, false, request)
                            .await
                    }
                }
                RequestTarget::Probe { .. } => {
                    // Non-GET/HEAD requests on `/healthz` or `/readyz` on the
                    // matched origin follow the normal non-API path.
                    if !hosting.placement.hosts_spaces() {
                        hosting.oneshot_host(request).await
                    } else {
                        hosting
                            .dispatch_single_origin_space(
                                default_address,
                                false,
                                false,
                                false,
                                request,
                            )
                            .await
                    }
                }
                RequestTarget::Internal
                | RequestTarget::SpaceSubdomain { .. }
                | RequestTarget::UnknownHost => StatusCode::NOT_FOUND.into_response(),
            };
        }

        if let Some(readiness) = probe
            && is_ip_host
        {
            return hosting.pod_health_response(readiness, is_head);
        }
        let topology = RoutingTopology::Subdomain {
            domain: &hosting.cp.config.domain,
        };
        // Classify the host using the shared topology rules; passing a non-probe
        // path keeps Space subdomain `/healthz` probes routed to their Space
        // (or 421 on a stateless Host / released Pod) while root-domain probes
        // answer Pod health across all roles.
        match classify_request(topology, host_name, "/") {
            RequestTarget::HostPlane => {
                if let Some(readiness) = probe {
                    return hosting.pod_health_response(readiness, is_head);
                }
                if !hosting.placement.serves_host_plane() {
                    return StatusCode::NOT_FOUND.into_response();
                }
                hosting.oneshot_host(request).await
            }
            RequestTarget::SpaceSubdomain { address } => {
                hosting.dispatch_subdomain_space(address, request).await
            }
            RequestTarget::UnknownHost => {
                if hosting.cp.policy.allow_custom_space_domains {
                    hosting.dispatch_custom_host_space(host_name, request).await
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }
            RequestTarget::Internal
            | RequestTarget::Probe { .. }
            | RequestTarget::SingleOriginMetrics
            | RequestTarget::SingleOriginSpace { .. } => StatusCode::NOT_FOUND.into_response(),
        }
    }

    async fn dispatch_internal(
        self: &Arc<Self>,
        peer: SocketAddr,
        request: Request<Body>,
    ) -> Response {
        let allowed = self.cp.proxy.internal_allowed(
            peer.ip(),
            request.method(),
            request.uri(),
            request.headers(),
        );
        if !allowed {
            return StatusCode::FORBIDDEN.into_response();
        }
        // Every internal Space route belongs to exactly one compute pool. A
        // Space Pod refuses another pool's Space before it can claim a lease,
        // wake or unfreeze it, or command this pool's Supervisor. The refusal
        // is a bare 421 that names no other-pool owner or address.
        if let Some(id) = internal_space_id(request.uri().path()) {
            match self.cp.spaces().space(id).await {
                Ok(Some(space)) if space.compute_pool != self.compute_pool => {
                    return StatusCode::MISDIRECTED_REQUEST.into_response();
                }
                Ok(_) => {}
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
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
            return match self.wake_space_local(id).await {
                Ok(()) => StatusCode::NO_CONTENT.into_response(),
                Err(HostingError::OwnerMoved) => self.owner_moved_response(id).await,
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
            return match self.unfreeze_space_local(id).await {
                Ok(()) => StatusCode::NO_CONTENT.into_response(),
                Err(HostingError::OwnerMoved) => self.owner_moved_response(id).await,
                Err(HostingError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
                Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
        }
        if request.method() == axum::http::Method::POST
            && let Some(id) = request
                .uri()
                .path()
                .strip_prefix("/internal/spaces/")
                .and_then(|path| path.strip_suffix("/channel-inbound"))
                .map(str::to_owned)
        {
            return self.dispatch_channel_inbound(&id, request).await;
        }
        self.handle_control_request(request).await
    }

    /// Delivers one inbound channel message forwarded by the poller Pod.
    ///
    /// The signed Gateway request already authenticated the sender and only a
    /// Pod that serves the internal control surface reaches this handler. This
    /// method answers for the Space: `204` when the message was delivered,
    /// `421` when another Pod owns it, `404` for a Space no longer present, and
    /// `503` for a delivery the poller should retry.
    async fn dispatch_channel_inbound(
        self: &Arc<Self>,
        raw_id: &str,
        request: Request<Body>,
    ) -> Response {
        let Ok(id) = raw_id.parse::<Id>() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        match self.cp.spaces().space(id).await {
            Ok(Some(space))
                if space.deleted_at.is_none() && space.status != SpaceStatus::Deleted => {}
            // A deleted or unknown Space never accepts another message; the
            // poller must not retry a delivery that can never succeed.
            Ok(_) => return StatusCode::NOT_FOUND.into_response(),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
        // A Cluster Poller may be any Pod while the Space Owner is another, so
        // this Pod must not deliver on a lease it does not hold. Local and
        // Standalone deployments never reach the internal route; a Pod without
        // a Cluster control pool (unit fixtures) has no lease to check.
        #[cfg(feature = "postgres")]
        if self.cp.cluster_pool.is_some() {
            match self.owner(id).await {
                Ok(Owner::Local { .. }) | Ok(Owner::Cold { .. }) => {}
                Ok(Owner::Remote { .. }) => return self.owner_moved_response(id).await,
                Ok(Owner::Unavailable) | Err(_) => {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
            }
        }
        let bytes = match to_bytes(request.into_body(), CHANNEL_INBOUND_BODY_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => return StatusCode::BAD_REQUEST.into_response(),
        };
        let Ok(inbound) = serde_json::from_slice::<ChannelInbound>(&bytes) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        tracing::info!(
            target: "neha::cluster",
            event = "cluster.channel_inbound.received",
            space = %id,
            connection = %inbound.connection,
            message = %inbound.message_id,
            "a Space Pod received an internal channel inbound request"
        );
        match self.deliver_channel_inbound_local(id, inbound).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(HostingError::OwnerMoved) => self.owner_moved_response(id).await,
            Err(HostingError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
            Err(error) => {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.channel_inbound.failed",
                    space = %id,
                    error = %error,
                    "an internal channel inbound request failed; the poller retries"
                );
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            }
        }
    }

    async fn dispatch_single_origin_space(
        self: &Arc<Self>,
        address: &str,
        is_api: bool,
        is_metrics: bool,
        is_public_page: bool,
        request: Request<Body>,
    ) -> Response {
        let default = match self.cp.spaces().space_by_address(address).await {
            Ok(Some(space)) => space,
            Ok(None) => {
                if is_public_page {
                    return StatusCode::NOT_FOUND.into_response();
                }
                if is_metrics {
                    return Self::setup_required_response();
                }
                if is_api {
                    return Self::setup_required_api_response();
                }
                return self.oneshot_host(request).await;
            }
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
        // The pool ownership guard precedes every state check: a Space Pod
        // must answer another pool's default Space with a bare 421, leaking
        // neither its status nor falling back to the Host plane.
        if default.compute_pool != self.compute_pool {
            return StatusCode::MISDIRECTED_REQUEST.into_response();
        }
        let active = default.deleted_at.is_none() && default.status == SpaceStatus::Active;
        if !active {
            if is_public_page {
                return StatusCode::NOT_FOUND.into_response();
            }
            if is_metrics {
                return Self::setup_required_response();
            }
            if is_api {
                if default.deleted_at.is_none() && default.status == SpaceStatus::Creating {
                    return Self::setup_required_api_response();
                }
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            return self.oneshot_host(request).await;
        }
        if is_public_page {
            let host = request
                .headers()
                .get(HOST)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            if !self.public_pages_host_matches(default.id, host).await {
                return StatusCode::NOT_FOUND.into_response();
            }
        }
        let runtime = match self.space_for(&default).await {
            Ok(runtime) => runtime,
            Err(status) => {
                if status == StatusCode::MISDIRECTED_REQUEST {
                    return self.owner_moved_response(default.id).await;
                }
                return status.into_response();
            }
        };
        self.oneshot_space(Some(default.id), &runtime, request)
            .await
    }

    /// Dispatches one Space-scoped public snapshot request
    /// (`/p/<space_id>/<token>` or `/t/<space_id>/<token>`, optionally with
    /// the template `/download` suffix) to the Space that id names in the
    /// `host_spaces` directory.
    ///
    /// A disabled, deleted, or unknown Space, a Host that is not that Space's
    /// configured public origin, and a Space owned by another compute pool all
    /// answer without opening a runtime: the Host and Space are checked from
    /// the cold Space's configuration first. A Space owned elsewhere moves the
    /// caller with the standard `421`.
    async fn dispatch_public_page(
        self: &Arc<Self>,
        space_id: Id,
        request: Request<Body>,
    ) -> Response {
        if !self.placement.hosts_spaces() {
            return StatusCode::NOT_FOUND.into_response();
        }
        let space = match self.cp.spaces().space(space_id).await {
            Ok(Some(space))
                if space.status == SpaceStatus::Active && space.deleted_at.is_none() =>
            {
                space
            }
            Ok(_) => return StatusCode::NOT_FOUND.into_response(),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
        if space.compute_pool != self.compute_pool {
            return StatusCode::MISDIRECTED_REQUEST.into_response();
        }
        let host = request
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if !self.public_pages_host_matches(space.id, host).await {
            return StatusCode::NOT_FOUND.into_response();
        }
        let runtime = match self.space_for(&space).await {
            Ok(runtime) => runtime,
            Err(status) => {
                if status == StatusCode::MISDIRECTED_REQUEST {
                    return self.owner_moved_response(space.id).await;
                }
                return status.into_response();
            }
        };
        self.oneshot_space(Some(space.id), &runtime, request).await
    }

    /// Checks the public snapshot Host against the cold Space's own
    /// configuration.
    ///
    /// This reads only `config.toml`; it never opens the Record, starts the
    /// runtime, or populates the serving map. Unknown Hosts therefore cannot
    /// turn a `/p/` or `/t/` probe into a cold-Space wake.
    async fn public_pages_host_matches(&self, space_id: Id, host: &str) -> bool {
        let Ok(config) = neha_space::config::Config::load_with_storage_at(
            &self.space_path(space_id),
            Some(self.cp.storage.for_space(space_id)),
        ) else {
            return false;
        };
        if !config
            .public_pages
            .enabled(self.cp.proxy.deployment(), &self.cp.policy.address_mode)
        {
            return false;
        }
        let Some(origin) = config.public_pages.origin.as_deref() else {
            return false;
        };
        // The public origin must stay outside the deployment domain and, in a
        // Subdomain deployment, the Space wildcard. A stale or hand-edited
        // Space config can never claim a signed-in host for anonymous pages.
        let space_subdomains = matches!(self.cp.policy.address_mode, AddressMode::Subdomain { .. });
        if neha::config::PublicPagesConfig::check_origin_isolation(
            origin,
            &self.cp.config.domain,
            space_subdomains,
        )
        .is_err()
        {
            return false;
        }
        reqwest::Url::parse(origin)
            .ok()
            .is_some_and(|origin| single_origin_host(host, &origin))
    }

    async fn dispatch_subdomain_space(
        self: &Arc<Self>,
        address: &str,
        request: Request<Body>,
    ) -> Response {
        if !self.placement.hosts_spaces() {
            #[cfg(feature = "postgres")]
            {
                let space = match self.cp.spaces().space_by_address(address).await {
                    Ok(space) => space,
                    Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
                // When a Space has an Operator-configured custom domain, that
                // custom domain is its sole authoritative host; the built-in
                // subdomain must stop serving it (404, never 421).
                let space = space.filter(|s| s.custom_host.is_none());
                let owner = if let Some(space) = space.as_ref() {
                    self.owner_address(space.id).await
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
            {
                let _ = (address, request);
                return StatusCode::NOT_FOUND.into_response();
            }
        }
        let space = match self.space_row_by_address(address).await {
            Ok(space) => space,
            Err(status) => return status.into_response(),
        };
        if space.custom_host.is_some() {
            return StatusCode::NOT_FOUND.into_response();
        }
        self.dispatch_resolved_space(space, request).await
    }

    async fn dispatch_custom_host_space(
        self: &Arc<Self>,
        host_name: &str,
        request: Request<Body>,
    ) -> Response {
        if !self.placement.hosts_spaces() {
            #[cfg(feature = "postgres")]
            {
                let space = match self.cp.spaces().space_by_custom_host(host_name).await {
                    Ok(space) => space,
                    Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
                let owner = if let Some(space) = space.as_ref() {
                    self.owner_address(space.id).await
                } else {
                    None
                };
                return if space.is_some() {
                    Self::owner_moved_response_with(owner)
                } else {
                    StatusCode::NOT_FOUND.into_response()
                };
            }
            #[cfg(not(feature = "postgres"))]
            {
                let _ = (host_name, request);
                return StatusCode::NOT_FOUND.into_response();
            }
        }
        let space = match self.space_row_by_custom_host(host_name).await {
            Ok(space) => space,
            Err(status) => return status.into_response(),
        };
        self.dispatch_resolved_space(space, request).await
    }

    async fn dispatch_resolved_space(
        self: &Arc<Self>,
        space: HostSpace,
        request: Request<Body>,
    ) -> Response {
        let runtime = match self.space_for(&space).await {
            Ok(runtime) => runtime,
            Err(status) => {
                #[cfg(feature = "postgres")]
                if status == StatusCode::MISDIRECTED_REQUEST {
                    let owner = self.owner_address(space.id).await;
                    return Self::owner_moved_response_with(owner);
                }
                return status.into_response();
            }
        };
        self.oneshot_space(None, &runtime, request).await
    }

    async fn oneshot_host(self: &Arc<Self>, request: Request<Body>) -> Response {
        match self.router().oneshot(request).await {
            Ok(response) => response,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    async fn oneshot_space(
        &self,
        space_id: Option<Id>,
        runtime: &SpaceRuntime,
        request: Request<Body>,
    ) -> Response {
        match runtime.router().oneshot(request).await {
            Ok(response) => {
                if response.status() == StatusCode::SERVICE_UNAVAILABLE
                    && runtime.is_draining_store_closed()
                    && !self.pod_is_fenced()
                    && self.wait_for_draining_close(runtime).await
                        == StatusCode::MISDIRECTED_REQUEST
                {
                    let id = space_id.or_else(|| runtime.space_id().parse::<Id>().ok());
                    if let Some(space_id) = id {
                        return self.owner_moved_response(space_id).await;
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
    /// Readiness flips to `503` as soon as shutdown starts, a Cluster Space
    /// Pod drains or self-fences, or a background task failed. Liveness keeps
    /// answering `200` through graceful drain and an external PostgreSQL
    /// outage so Kubernetes does not crash-loop a rejoining Pod; it answers
    /// `503` only when an internal task died or a fenced unload wedged.
    fn pod_health_response(&self, readiness: bool, head: bool) -> Response {
        if self.is_internally_fatal() || (readiness && self.cluster_fenced_or_draining()) {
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

/// Returns the Space identifier of one `/internal/spaces/{id}/*` request path.
fn internal_space_id(path: &str) -> Option<Id> {
    path.strip_prefix("/internal/spaces/")?
        .split_once('/')
        .and_then(|(id, _)| id.parse::<Id>().ok())
}

/// Whether a `neha-computer/1` peer may reach one request path: the Computer
/// channel, the Space socket, Chat and File downloads, and the Bot Shell.
///
/// `POST /api/host/direct/renew-grant` is the one deliberate exception
/// outside those routes. A Remote Local Computer renews its relay grant
/// through its active bridge, and that bridge speaks only this ALPN; the
/// route itself demands the peer transport, an active pairing row, and the
/// Computer's own credential, and returns only that peer's grant, so it opens
/// nothing else on the Host API. Every other path, including the rest of
/// `/api/host/*`, `/api/login*`, `/api/space/*`, and `/api/computer/ticket`,
/// answers `403` before any Host or Space route runs.
pub(crate) fn computer_peer_path_allowed(method: &Method, path: &str) -> bool {
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    match segments.as_slice() {
        ["api", "computer", "socket" | "screen"] | ["api", "socket"] => true,
        ["api", "chats", chat, "files"] => !chat.is_empty(),
        ["api", "files", id] => !id.is_empty(),
        ["api", "bot", ..] => true,
        ["api", "host", "direct", "renew-grant"] => *method == Method::POST,
        _ => false,
    }
}

#[cfg(test)]
mod channel_inbound_route_tests {
    use std::net::SocketAddr;

    use axum::extract::ConnectInfo;
    use axum::http::header::HOST;
    use axum::http::{Method, Uri};
    use neha::id::Id;
    use neha_space::config::Storage;

    use super::*;

    fn config(root: &std::path::Path) -> Config {
        Config {
            root: root.to_path_buf(),
            storage: Storage::Local,
            domain: "neha.example.com".to_owned(),
            origin: "https://neha.example.com".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        }
    }

    /// Builds one active Space owned by a fresh Account.
    async fn hosting_with_space(
        directory: &std::path::Path,
    ) -> (Arc<DeploymentRuntime>, HostSpace) {
        let store = HostStore::open(directory).await.expect("the Host store");
        let hosting = Hosting::for_test(config(directory), store);
        let owner = hosting
            .cp
            .store()
            .create_account("owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "cluster-space", "Cluster Space", owner.id)
            .await
            .expect("the Space row");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("an active Space");
        (hosting, space)
    }

    /// Makes one Hosting answer the signed internal surface as a Space Pod.
    #[cfg(feature = "postgres")]
    fn serve_internal_control(hosting: &mut Arc<DeploymentRuntime>) {
        crate::runtime::with_runtime_mut(hosting, |runtime| {
            runtime.placement = SpacePlacement::cluster_for_test(Role::Space);
        });
        crate::runtime::with_control_plane_mut(hosting, |cp| {
            cp.proxy =
                neha_net::proxy::ProxyConfig::cluster_for_test("gateway-secret", "127.0.0.1/32")
                    .expect("the Cluster proxy policy");
        });
    }

    fn inbound_body(connection: Id) -> Body {
        Body::from(
            serde_json::json!({
                "connection": connection,
                "sender_id": "wx-user",
                "message_id": "message-1",
                "text": "hello",
                "files": [],
                "quoted_text": null,
                "context_token": "context-1",
                "received_at_ms": 1_700_000_000_000_i64,
            })
            .to_string(),
        )
    }

    async fn send(hosting: &Arc<DeploymentRuntime>, path: &str, body: Body) -> StatusCode {
        send_with_signature(hosting, path, body, true).await
    }

    async fn send_with_signature(
        hosting: &Arc<DeploymentRuntime>,
        path: &str,
        body: Body,
        signed: bool,
    ) -> StatusCode {
        let uri = path.parse::<Uri>().expect("the request URI");
        let signature = signed.then(|| {
            hosting
                .cp
                .proxy
                .sign_internal(&Method::POST, &uri, "neha.example.com")
        });
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(HOST, "neha.example.com");
        if let Some(Some(signature)) = signature {
            request = request.header(neha::cluster::GATEWAY_SIGNATURE_HEADER, signature);
        }
        let mut request = request.body(body).expect("the request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_001))));
        hosting
            .deployment_router()
            .oneshot(request)
            .await
            .expect("the router answers")
            .status()
    }

    /// A Local or Standalone deployment has no internal control surface at all.
    #[tokio::test]
    async fn an_in_process_deployment_answers_the_channel_inbound_route_with_404() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let (hosting, space) = hosting_with_space(directory.path()).await;
        let path = format!("/internal/spaces/{}/channel-inbound", space.id);
        assert_eq!(
            send(&hosting, &path, inbound_body(Id::new())).await,
            StatusCode::NOT_FOUND,
        );
        assert_eq!(
            send(
                &hosting,
                "/internal/spaces/not-an-id/channel-inbound",
                Body::empty()
            )
            .await,
            StatusCode::NOT_FOUND,
        );
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn a_cluster_space_pod_checks_the_signature_and_maps_channel_inbound_statuses() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let (mut hosting, space) = hosting_with_space(directory.path()).await;
        serve_internal_control(&mut hosting);
        let path = format!("/internal/spaces/{}/channel-inbound", space.id);

        // Without the Gateway signature every internal path is forbidden.
        assert_eq!(
            send_with_signature(&hosting, &path, inbound_body(Id::new()), false).await,
            StatusCode::FORBIDDEN,
        );
        // Parameters and bodies that can never become a delivery are refused.
        assert_eq!(
            send(
                &hosting,
                "/internal/spaces/not-an-id/channel-inbound",
                Body::empty(),
            )
            .await,
            StatusCode::BAD_REQUEST,
        );
        assert_eq!(
            send(&hosting, &path, Body::from("{")).await,
            StatusCode::BAD_REQUEST,
        );
        let unknown = format!("/internal/spaces/{}/channel-inbound", Id::new());
        assert_eq!(
            send(&hosting, &unknown, inbound_body(Id::new())).await,
            StatusCode::NOT_FOUND,
        );

        // An already-open Space on this Pod takes the message; an unknown
        // connection is acknowledged without action, exactly as the local
        // delivery path reports it.
        hosting
            .open_runtime("cluster-space")
            .await
            .expect("the Space opens on this Pod");
        assert_eq!(
            send(&hosting, &path, inbound_body(Id::new())).await,
            StatusCode::NO_CONTENT,
        );

        // A drain that began after the runtime was released moves the
        // request to the next Owner instead of retrying here.
        hosting.stop_space_runtime(space.id).await;
        hosting.cp.begin_shutdown();
        assert_eq!(
            send(&hosting, &path, inbound_body(Id::new())).await,
            StatusCode::MISDIRECTED_REQUEST,
        );
    }
}

#[cfg(test)]
mod computer_peer_router_tests {
    use std::net::SocketAddr;

    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::header::HOST;
    use axum::http::{Method, Request, StatusCode};
    use neha_space::config::Storage;

    use super::*;

    /// A Local single-Space deployment with no Space opened yet: the Computer
    /// channel's own routes answer from it, while every refused path never
    /// gets that far.
    async fn local_hosting(directory: &std::path::Path) -> Arc<DeploymentRuntime> {
        let store = HostStore::open(directory).await.expect("the Host store");
        Hosting::for_test(
            Config {
                root: directory.to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        )
    }

    async fn send(
        router: &Router,
        method: &Method,
        path: &str,
        peer_origin: &str,
    ) -> (StatusCode, String) {
        let mut request = Request::builder()
            .method(method.clone())
            .uri(path)
            .header(HOST, peer_origin)
            .body(Body::empty())
            .expect("the request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_003))));
        let response = router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers");
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("the body");
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    /// The whitelist is a path decision; the table pins both sides of it,
    /// including the single renewal exception and its method.
    #[test]
    fn computer_peer_paths_admit_the_channel_and_refuse_everything_else() {
        for path in [
            "/api/computer/socket",
            "/api/computer/screen",
            "/api/socket",
            "/api/chats/abc/files",
            "/api/files/abc",
            "/api/bot",
            "/api/bot/messages",
            "/api/bot/files/abc",
        ] {
            assert!(
                computer_peer_path_allowed(&Method::GET, path),
                "{path} belongs to the Computer channel"
            );
        }
        for (method, path) in [
            (Method::GET, "/api/host/direct/renew-grant"),
            (Method::GET, "/api/host/config"),
            (Method::POST, "/api/host/config"),
            (Method::POST, "/api/host/direct/pair"),
            (Method::POST, "/api/host/login"),
            (Method::POST, "/api/login"),
            (Method::POST, "/api/computer/ticket"),
            (Method::GET, "/api/space/bootstrap"),
            (Method::GET, "/api/socket/"),
            (Method::GET, "/api/chats/files"),
            (Method::GET, "/api/chats/a/b/files"),
            (Method::GET, "/api/files"),
            (Method::GET, "/api//socket"),
            (Method::GET, "/"),
            (Method::GET, "/healthz"),
        ] {
            assert!(
                !computer_peer_path_allowed(&method, path),
                "{} {path} stays behind the whitelist",
                method
            );
        }
        assert!(
            computer_peer_path_allowed(&Method::POST, "/api/host/direct/renew-grant"),
            "the renewal route is the one exception, for POST only"
        );
    }

    #[tokio::test]
    async fn the_computer_peer_router_refuses_the_host_api_and_sign_in_before_any_route_runs() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let hosting = local_hosting(directory.path()).await;
        let internal_origin = hosting.cp.public_origin();
        let peer_origin = "https://0123456789abcdef.p2p.neha.invalid";
        let router = hosting.computer_peer_router(&internal_origin, peer_origin);
        for (method, path) in [
            (Method::GET, "/api/host/config"),
            (Method::POST, "/api/host/config"),
            (Method::POST, "/api/host/direct/pair"),
            (Method::POST, "/api/host/login"),
            (Method::POST, "/api/login"),
            (Method::GET, "/api/space/bootstrap"),
            (Method::POST, "/api/computer/ticket"),
        ] {
            let (status, body) = send(&router, &method, path, peer_origin).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
            assert!(
                body.is_empty(),
                "{method} {path} never reached a route: {body}"
            );
        }
        // The path table above proves the Computer channel passes the
        // whitelist; this router fixture has no P2P transport marker, so the
        // Space's own guard is expected to refuse a bare request. The real
        // `ALPN_COMPUTER` transport path is exercised in
        // `runtime::direct::tests` with a live P2P server.
    }
}

#[cfg(all(test, feature = "postgres"))]
mod public_pages_route_tests {
    use std::net::SocketAddr;
    use std::path::Path;

    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::header::HOST;
    use axum::http::{Request, StatusCode};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use neha::id::Id;
    use neha_space::config::{DeploymentMode, DeploymentPolicy, Storage};

    use super::*;

    const DOMAIN: &str = "neha.example.com";
    const PUBLIC_ORIGIN: &str = "https://pages.example.net";

    fn config(root: &Path, multi_space: bool) -> Config {
        Config {
            root: root.to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: format!("https://{DOMAIN}"),
            external_origin: None,
            ui: None,
            multi_space,
            worker_config: None,
            mailer: None,
        }
    }

    fn deployment_template_bytes() -> Vec<u8> {
        neha::template::parse_bot_template(
            br#"{"format":"neha-bot-template","version":1,"name":"Deployment helper","description":"A hosted helper template."}"#,
        )
        .expect("a valid template")
        .to_canonical_bytes()
        .expect("canonical template bytes")
    }

    /// Builds one active Space whose `config.toml` names `PUBLIC_ORIGIN` and
    /// whose blobs hold one public Page snapshot and one public template
    /// snapshot named by `token`.
    async fn hosting_with_public_space(
        directory: &Path,
        deployment: DeploymentMode,
        multi_space: bool,
        address: &str,
        token: &str,
    ) -> (Arc<DeploymentRuntime>, HostSpace) {
        let store = HostStore::open(directory).await.expect("the Host store");
        let policy =
            DeploymentPolicy::resolve(deployment, multi_space, Some(DOMAIN), false, false, None)
                .expect("the deployment policy");
        let mut hosting =
            Hosting::for_test_with_policy(config(directory, multi_space), store, policy);
        // Apply the deployment's proxy policy; the in-process test helper
        // builds a Local one by default.
        crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
            cp.proxy = if deployment == DeploymentMode::Cluster {
                ProxyConfig::cluster_for_test("public-pages-test", "127.0.0.1/32")
                    .expect("the Cluster test proxy")
            } else {
                ProxyConfig::standalone_for_test()
            };
        });
        let owner = hosting
            .cp
            .store()
            .create_account("owner@example.com", "Owner", "unused", true, 1)
            .await
            .expect("the Owner Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), address, "Public Space", owner.id)
            .await
            .expect("the Space row");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("an active Space");
        let space_path = hosting.space_path(space.id);
        std::fs::create_dir_all(&space_path).expect("the Space home");
        std::fs::write(
            space_path.join("config.toml"),
            format!(
                "[public_pages]\norigin = \"{PUBLIC_ORIGIN}\"\nallow_public_page_links = true\n"
            ),
        )
        .expect("the Space public Pages config");
        let blobs = neha_blob::blobs::Blobs::open(&space_path.join("blobs"), &Storage::Local)
            .expect("the Space blobs");
        let raw = URL_SAFE_NO_PAD
            .decode(token)
            .expect("the fixture token is base64url");
        blobs
            .put_public_page(
                &neha::blob::digest(&raw),
                bytes::Bytes::from_static(b"<h1>Deployment public Page</h1>"),
            )
            .await
            .expect("the public snapshot");
        blobs
            .put_public_template(&neha::blob::digest(&raw), &deployment_template_bytes())
            .await
            .expect("the public template snapshot");
        hosting
            .cp
            .store()
            .insert_space(Id::new(), "pending", "Pending Space", owner.id)
            .await
            .expect("a Space that is not active");
        (hosting, space)
    }

    async fn send_request(
        hosting: &Arc<DeploymentRuntime>,
        host: &str,
        path: &str,
        accept: Option<&str>,
    ) -> Response {
        let mut builder = Request::builder().uri(path).header(HOST, host);
        if let Some(accept) = accept {
            builder = builder.header("accept", accept);
        }
        let mut request = builder.body(Body::empty()).expect("the request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40_002))));
        hosting
            .deployment_router()
            .oneshot(request)
            .await
            .expect("the router answers")
    }

    async fn send(hosting: &Arc<DeploymentRuntime>, host: &str, path: &str) -> StatusCode {
        send_request(hosting, host, path, None).await.status()
    }

    #[tokio::test]
    async fn public_pages_route_by_space_id_in_every_multi_space_topology() {
        let token = URL_SAFE_NO_PAD.encode([0x52_u8; 32]);
        for (deployment, multi_space, address) in [
            (DeploymentMode::Standalone, true, "team"),
            (DeploymentMode::Cluster, true, "team"),
            (DeploymentMode::Cluster, false, "default"),
        ] {
            let directory = tempfile::tempdir().expect("a temporary directory");
            let (hosting, space) = hosting_with_public_space(
                directory.path(),
                deployment,
                multi_space,
                address,
                &token,
            )
            .await;
            let label = format!("{deployment:?} multi_space={multi_space}");

            // The public origin routes `/p/<space_id>/<token>` to the Space
            // that id names.
            assert_eq!(
                send(
                    &hosting,
                    "pages.example.net",
                    &format!("/p/{}/{token}", space.id),
                )
                .await,
                StatusCode::OK,
                "{label}"
            );
            // Template links use the same immutable Space routing, and
            // `/download` reaches the handler with the exact path.
            let page = send_request(
                &hosting,
                "pages.example.net",
                &format!("/t/{}/{token}", space.id),
                Some("text/html"),
            )
            .await;
            assert_eq!(page.status(), StatusCode::OK, "{label}");
            let page_body = to_bytes(page.into_body(), 256 * 1024)
                .await
                .expect("the template preview body");
            assert!(
                std::str::from_utf8(&page_body)
                    .expect("UTF-8 preview")
                    .contains("Deployment helper"),
                "{label}"
            );
            let download = send_request(
                &hosting,
                "pages.example.net",
                &format!("/t/{}/{token}/download", space.id),
                Some("text/html"),
            )
            .await;
            assert_eq!(download.status(), StatusCode::OK, "{label}");
            assert_eq!(
                download.headers()["content-type"],
                neha::template::BOT_TEMPLATE_MEDIA_TYPE
            );
            let download_body = to_bytes(download.into_body(), 256 * 1024)
                .await
                .expect("the template download body");
            assert_eq!(
                download_body.as_ref(),
                deployment_template_bytes(),
                "{label}"
            );
            // Another Space's id, an unknown id, and the legacy single-token
            // link never resolve on the public origin.
            let other = Id::new();
            let pending = hosting
                .cp
                .store()
                .space_by_address("pending")
                .await
                .expect("the pending Space lookup")
                .expect("the pending Space");
            for path in [
                format!("/p/{other}/{token}"),
                format!("/p/{}/{token}", pending.id),
                format!("/p/{token}"),
                format!("/t/{other}/{token}"),
                format!("/t/{}/{token}", pending.id),
                format!("/t/{token}"),
            ] {
                assert_eq!(
                    send(&hosting, "pages.example.net", &path).await,
                    StatusCode::NOT_FOUND,
                    "{label} {path}"
                );
            }
            // The root domain and the Space's own subdomain never serve the
            // public snapshot.
            for host in [
                DOMAIN.to_owned(),
                format!("{address}.{DOMAIN}"),
                "unknown.example.net".to_owned(),
            ] {
                assert_eq!(
                    send(&hosting, &host, &format!("/p/{}/{token}", space.id)).await,
                    StatusCode::NOT_FOUND,
                    "{label} {host}"
                );
                assert_eq!(
                    send(&hosting, &host, &format!("/t/{}/{token}", space.id)).await,
                    StatusCode::NOT_FOUND,
                    "{label} {host} template"
                );
            }
        }
    }
}
