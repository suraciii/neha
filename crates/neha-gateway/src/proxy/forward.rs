//! Request routing, cold-Space wake, forwarding, and retry targets.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::Body;
use axum::http::header::{CONNECTION, EXPECT, HOST, UPGRADE};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, Version};
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper::upgrade::OnUpgrade as HyperOnUpgrade;
use neha::cluster::GATEWAY_SIGNATURE_HEADER as SIGNATURE_HEADER;
use neha::id::Id;
use tokio::time::Instant;
use uuid::Uuid;

use crate::config::{PoolGatewayUrl, trusted_peer};
use crate::directory::SpacePlacement;
use crate::rendezvous;

use super::cache::{
    MisdirectedRefresh, NodeSnapshot, owner_needs_node_refresh, rendezvous_excluding,
    resolve_placement_owner,
};

use super::http::{
    BodyProgress, ContinueGate, POOL_FORWARDED_HEADER, ProgressBody, Replay, ReplayBody,
    RequestHead, RootReplay, Upstream, connection_retry_body, end_to_end_headers, forwarded,
    is_websocket_upgrade, owner_addr_header, rate_limited, raw_target, root_replay_policy,
    single_host, state_host, target_pod_query,
};

use super::tunnel::tunnel;

use super::State;

const MAX_WAKE_ATTEMPTS: usize = 4;

#[derive(Clone, Copy)]
pub(super) enum SpaceSelector<'a> {
    Address(&'a str),
    CustomHost(&'a str),
    Id(Id),
}

/// An owned Space lookup key remembered across requests.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum OwnedSpaceSelector {
    Address(String),
    CustomHost(String),
    Id(Id),
}

impl From<SpaceSelector<'_>> for OwnedSpaceSelector {
    fn from(selector: SpaceSelector<'_>) -> Self {
        match selector {
            SpaceSelector::Address(address) => Self::Address(address.to_owned()),
            SpaceSelector::CustomHost(host) => Self::CustomHost(host.to_owned()),
            SpaceSelector::Id(id) => Self::Id(id),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteKind {
    Public,
    PublicSingle,
    PublicPage,
    InternalActivation,
    InternalPoolNode,
    InternalControl,
    InternalMemberProvision,
}

/// The request facts every retry-target recomputation shares.
///
/// Beside this context a recomputation names only its Space-specific inputs:
/// the lookup key, the route kind, the validated Host header, and the client
/// peer.
#[derive(Clone, Copy)]
struct SpaceRouteCtx<'a> {
    selector: SpaceSelector<'a>,
    route: RouteKind,
    host: &'a str,
    peer: SocketAddr,
}

/// What one `421` answer reports about the request it refused.
pub(super) struct MisdirectedReport {
    /// The Pod that answered `421`.
    pub(super) answered: SocketAddr,
    /// When the request last read the membership snapshot's fetch time,
    /// before the attempt that was refused.
    pub(super) before_snapshot: Instant,
    /// When the `421` was observed.
    pub(super) misdirected_at: Instant,
    /// The owner the answering Pod named, if any.
    pub(super) reported_owner: Option<SocketAddr>,
}

impl State {
    /// Routes one request on the dedicated public Pages origin.
    ///
    /// That origin answers only the Space-scoped `/p/<space_id>/<token>` and
    /// `/t/<space_id>/<token>` links (and the template `/download` suffix),
    /// preserving the exact path; every other path, including a single-token
    /// `/p/<token>` or `/t/<token>` link, is the same 404 a Space's public
    /// route gives. The immutable Space id is looked up through the
    /// directory, and a disabled or deleted Space answers 404 even though the
    /// id lookup itself keeps it visible for Owner control.
    pub(super) async fn public_page(&self, request: Request<Body>, peer: SocketAddr) -> Response {
        let Some(neha::routing::PublicSnapshotPath::Space { space_id, .. }) =
            neha::routing::classify_public_snapshot_path(request.uri().path())
        else {
            return StatusCode::NOT_FOUND.into_response();
        };
        self.space(
            request,
            peer,
            SpaceSelector::Id(space_id),
            RouteKind::PublicPage,
            None,
        )
        .await
    }

    /// Returns whether a SingleOrigin browser-shell request belongs to the
    /// default Space rather than the Host root origin.
    ///
    /// A Space in a remote compute pool always routes through the regular Space
    /// path so the cross-pool gateway or its fail-closed 503 decides; it must
    /// never fall back to the local Host root. A local Space still needs a live
    /// owner to replace the Host shell, and unknown Spaces keep the Host
    /// fallback. Unresolved owners use the same single-flight,
    /// completion-cooldown path as public routing, so repeated root requests
    /// cannot bypass the refresh budget.
    pub(super) async fn single_origin_shell_routes_to_space(&self, address: &str) -> bool {
        let selector = SpaceSelector::Address(address);
        if let Some(placement) = self.cached_space(selector, Instant::now()) {
            if !self.is_local_pool(&placement.compute_pool) {
                return true;
            }
            if let Ok(snapshot) = self.snapshot()
                && self.owner(&placement, &snapshot).is_some()
            {
                return true;
            }
        }
        match self.resolve_unresolved_owner(selector, None).await {
            Ok((snapshot, Some(placement))) => {
                !self.is_local_pool(&placement.compute_pool)
                    || self.owner(&placement, &snapshot).is_some()
            }
            _ => false,
        }
    }

    fn allow_unknown(&self, request: &Request<Body>, peer: SocketAddr) -> bool {
        let client_ip = forwarded(&self.config, peer, request.headers()).0;
        self.unknown.lock().expect("Gateway unknown limiter").allow(
            &state_host(request),
            client_ip,
            self.config.unknown_rate_limit,
            self.config.unknown_rate_window,
        )
    }

    pub(super) async fn internal(&self, request: Request<Body>, peer: SocketAddr) -> Response {
        if !trusted_peer(&self.config, peer.ip()) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let host = match single_host(request.headers()) {
            Ok(host) => host,
            Err(status) => return status.into_response(),
        };
        let target = raw_target(request.uri());
        let supplied = request
            .headers()
            .get(SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        if !self
            .signature
            .verify(request.method().as_str(), &target, &host, supplied)
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        let Some(rest) = request.uri().path().strip_prefix("/internal/spaces/") else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let mut parts = rest.split('/');
        let Some(id) = parts.next().and_then(|value| value.parse::<Id>().ok()) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let Some(action) = parts.next().filter(|value| !value.is_empty()) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if parts.next().is_some() {
            return StatusCode::NOT_FOUND.into_response();
        }
        let route = match action {
            "wake" | "unfreeze" => RouteKind::InternalActivation,
            "stop-workers" => RouteKind::InternalPoolNode,
            "member-provision" => RouteKind::InternalMemberProvision,
            _ => RouteKind::InternalControl,
        };
        if action == "space-domain-changed" {
            self.invalidate_cached_space(SpaceSelector::Id(id), id);
        }
        let target_pod = match target_pod_query(request.uri()) {
            Ok(target_pod) => target_pod,
            Err(status) => return status.into_response(),
        };
        self.space(request, peer, SpaceSelector::Id(id), route, target_pod)
            .await
    }

    pub(super) async fn space(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        selector: SpaceSelector<'_>,
        route: RouteKind,
        target_pod: Option<Uuid>,
    ) -> Response {
        let mut snapshot = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(status) => return status.into_response(),
        };
        let placement = match selector {
            SpaceSelector::Address(address) => {
                if let Some(placement) = self.cached_space(selector, Instant::now()) {
                    Some(placement)
                } else {
                    let negative = route == RouteKind::Public
                        && self
                            .negative
                            .lock()
                            .expect("Gateway negative cache")
                            .contains(address, Instant::now());
                    if negative {
                        if route == RouteKind::Public && !self.allow_unknown(&request, peer) {
                            return rate_limited();
                        }
                        None
                    } else {
                        match self.lookup_space(selector, false).await {
                            Ok(placement) => {
                                if placement.is_none() && route == RouteKind::Public {
                                    let allowed = self.allow_unknown(&request, peer);
                                    self.negative
                                        .lock()
                                        .expect("Gateway negative cache")
                                        .insert(address.to_owned(), Instant::now());
                                    if !allowed {
                                        return rate_limited();
                                    }
                                }
                                placement
                            }
                            Err(_) => {
                                return StatusCode::SERVICE_UNAVAILABLE.into_response();
                            }
                        }
                    }
                }
            }
            SpaceSelector::CustomHost(host) => {
                if let Some(placement) = self.cached_space(selector, Instant::now()) {
                    Some(placement)
                } else {
                    let neg_key = format!("host:{host}");
                    let negative = self
                        .negative
                        .lock()
                        .expect("Gateway negative cache")
                        .contains(&neg_key, Instant::now());
                    if negative {
                        if !self.allow_unknown(&request, peer) {
                            return rate_limited();
                        }
                        None
                    } else {
                        match self.lookup_space(selector, false).await {
                            Ok(placement) => {
                                if placement.is_none() {
                                    let allowed = self.allow_unknown(&request, peer);
                                    self.negative
                                        .lock()
                                        .expect("Gateway negative cache")
                                        .insert(neg_key, Instant::now());
                                    if !allowed {
                                        return rate_limited();
                                    }
                                }
                                placement
                            }
                            Err(_) => {
                                return StatusCode::SERVICE_UNAVAILABLE.into_response();
                            }
                        }
                    }
                }
            }
            SpaceSelector::Id(id) => {
                if route == RouteKind::PublicPage {
                    let key = id.to_string();
                    let negative = self
                        .negative
                        .lock()
                        .expect("Gateway negative cache")
                        .contains(&key, Instant::now());
                    if negative {
                        if !self.allow_unknown(&request, peer) {
                            return rate_limited();
                        }
                        None
                    } else {
                        match self.lookup_space(selector, false).await {
                            Ok(placement) => {
                                if placement.is_none() {
                                    let allowed = self.allow_unknown(&request, peer);
                                    self.negative
                                        .lock()
                                        .expect("Gateway negative cache")
                                        .insert(key, Instant::now());
                                    if !allowed {
                                        return rate_limited();
                                    }
                                }
                                placement
                            }
                            Err(_) => {
                                return StatusCode::SERVICE_UNAVAILABLE.into_response();
                            }
                        }
                    }
                } else {
                    match self.lookup_space(selector, false).await {
                        Ok(placement) => placement,
                        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    }
                }
            }
        };
        let Some(mut placement) = placement else {
            // The root origin is the deployment itself, not an unknown
            // subdomain. A missing default Space means setup or placement is
            // pending; it must not become a cacheable 404.
            return if route == RouteKind::PublicSingle {
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            } else {
                StatusCode::NOT_FOUND.into_response()
            };
        };
        if route == RouteKind::PublicPage && !placement.active {
            let allowed = self.allow_unknown(&request, peer);
            self.negative
                .lock()
                .expect("Gateway negative cache")
                .insert(placement.id.to_string(), Instant::now());
            return if allowed {
                StatusCode::NOT_FOUND.into_response()
            } else {
                rate_limited()
            };
        }
        if !self.is_local_pool(&placement.compute_pool) {
            return self.forward_remote_or_loop(request, peer, &placement).await;
        }
        if let Some(target_pod) = target_pod {
            let mut node_addr = snapshot
                .node_by_pod(&placement.compute_pool, target_pod)
                .map(|node| node.addr);
            if node_addr.is_none() {
                // A newly registered Pod can be in `cluster_nodes` before the
                // periodic membership refresh observes it. Refresh once,
                // sharing the work across concurrent callers through
                // `refresh_lock`, before reporting the exact target missing.
                if self.refresh_nodes().await.is_err() {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                snapshot = match self.snapshot() {
                    Ok(snapshot) => snapshot,
                    Err(status) => return status.into_response(),
                };
                node_addr = snapshot
                    .node_by_pod(&placement.compute_pool, target_pod)
                    .map(|node| node.addr);
            }
            let Some(node_addr) = node_addr else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            return self.forward_exact_node(request, peer, node_addr).await;
        }
        let mut owner = self.owner(&placement, &snapshot);
        if owner.is_none()
            && matches!(
                route,
                RouteKind::InternalControl
                    | RouteKind::InternalMemberProvision
                    | RouteKind::InternalPoolNode
            )
        {
            if self.refresh_nodes().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            match self.lookup_space(selector, true).await {
                Ok(Some(current)) => placement = current,
                Ok(None) => {}
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
            snapshot = match self.snapshot() {
                Ok(snapshot) => snapshot,
                Err(status) => return status.into_response(),
            };
            owner = self.owner(&placement, &snapshot);
            if owner.is_none() {
                if route == RouteKind::InternalControl {
                    return StatusCode::NO_CONTENT.into_response();
                }
                if route == RouteKind::InternalMemberProvision {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
            }
        }
        if owner.is_none()
            && matches!(
                route,
                RouteKind::Public
                    | RouteKind::PublicSingle
                    | RouteKind::PublicPage
                    | RouteKind::InternalActivation
            )
            && owner_needs_node_refresh(&placement, &snapshot)
        {
            let resolved = self
                .resolve_unresolved_owner(selector, Some(&placement))
                .await;
            let (next_snapshot, next_placement) = match resolved {
                Ok(resolved) => resolved,
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
            snapshot = next_snapshot;
            let Some(current) = next_placement else {
                return if route == RouteKind::PublicSingle {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                };
            };
            placement = current;
            owner = self.owner(&placement, &snapshot);
        }
        if owner.is_none()
            && matches!(
                route,
                RouteKind::InternalActivation | RouteKind::InternalPoolNode
            )
        {
            let Some(node) = rendezvous::select(
                &placement.id.to_string(),
                &placement.compute_pool,
                &snapshot.nodes,
            ) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            if route == RouteKind::InternalActivation {
                tracing::info!(
                    target: "neha::gateway",
                    event = "gateway.wake.cold",
                    space = %placement.id,
                    upstream = %node.addr,
                    "forwarding an internal activation to a cold Space"
                );
            } else {
                tracing::info!(
                    target: "neha::gateway",
                    event = "gateway.pool_node.cold",
                    space = %placement.id,
                    upstream = %node.addr,
                    "forwarding cold worker cleanup to a compute-pool Pod"
                );
            }
            return self
                .forward_space(request, peer, &placement, node.addr, route, selector)
                .await;
        }
        let Some(owner) = owner else {
            let Some(node) = rendezvous::select(
                &placement.id.to_string(),
                &placement.compute_pool,
                &snapshot.nodes,
            ) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            let host = match single_host(request.headers()) {
                Ok(host) => host,
                Err(status) => return status.into_response(),
            };
            match self
                .wake(selector, &placement, node.addr, &host, peer, &[])
                .await
            {
                WakeOutcome::Ready(addr) | WakeOutcome::Owner(addr) => {
                    if let Ok(current) = self.snapshot() {
                        self.remember_owner(&placement, &current, addr);
                    }
                    return self
                        .forward_space(request, peer, &placement, addr, route, selector)
                        .await;
                }
                WakeOutcome::Failed(status) => return status.into_response(),
            }
        };
        self.forward_space(request, peer, &placement, owner, route, selector)
            .await
    }

    async fn wake(
        &self,
        selector: SpaceSelector<'_>,
        placement: &SpacePlacement,
        addr: SocketAddr,
        host: &str,
        peer: SocketAddr,
        exclude: &[SocketAddr],
    ) -> WakeOutcome {
        let space_id = placement.id;
        let compute_pool = placement.compute_pool.as_str();
        let mut tried = Vec::with_capacity(exclude.len() + MAX_WAKE_ATTEMPTS);
        tried.extend_from_slice(exclude);
        let mut node = addr;
        let mut attempts = 0_usize;
        loop {
            if !tried.contains(&node) {
                tried.push(node);
            }
            attempts += 1;
            let before_snapshot = self.snapshot_fetched_at();
            let reported = match self
                .wake_once(node, space_id, compute_pool, host, peer, &tried)
                .await
            {
                WakeAttempt::Ready => return WakeOutcome::Ready(node),
                WakeAttempt::Owner(owner) => return WakeOutcome::Owner(owner),
                WakeAttempt::Failed(status) => return WakeOutcome::Failed(status),
                WakeAttempt::Misdirected { reported } => reported,
            };
            // The Pod that answered no longer owns or accepts the Space.
            // Refresh (per-source cooldown-limited and single-flight) and wake
            // another live, non-draining Pod instead of failing the request.
            if attempts >= MAX_WAKE_ATTEMPTS {
                return WakeOutcome::Failed(StatusCode::BAD_GATEWAY);
            }
            let misdirected_at = Instant::now();
            let refreshed = match self
                .refresh_after_misdirected(
                    selector,
                    space_id,
                    MisdirectedReport {
                        answered: node,
                        before_snapshot,
                        misdirected_at,
                        reported_owner: reported,
                    },
                )
                .await
            {
                Ok(refreshed) => refreshed,
                Err(_) => return WakeOutcome::Failed(StatusCode::BAD_GATEWAY),
            };
            if matches!(refreshed, MisdirectedRefresh::NotFound) {
                return WakeOutcome::Failed(StatusCode::NOT_FOUND);
            }
            let Ok(snapshot) = self.snapshot() else {
                return WakeOutcome::Failed(StatusCode::SERVICE_UNAVAILABLE);
            };
            let space_id_text = space_id.to_string();
            let owner = if let MisdirectedRefresh::Found(placement) = refreshed {
                resolve_placement_owner(&placement, &snapshot)
            } else {
                None
            };
            if let Some(owner) = owner.filter(|owner| !tried.contains(owner)) {
                return WakeOutcome::Owner(owner);
            }
            let Some(next) = rendezvous_excluding(&space_id_text, compute_pool, &snapshot, &tried)
            else {
                return WakeOutcome::Failed(StatusCode::SERVICE_UNAVAILABLE);
            };
            tracing::info!(
                target: "neha::gateway",
                event = "gateway.wake.misdirected_retry",
                space = %space_id,
                upstream = %node,
                retry_upstream = %next,
                "retrying a cold wake on another Pod"
            );
            node = next;
        }
    }

    async fn wake_once(
        &self,
        addr: SocketAddr,
        space_id: Id,
        compute_pool: &str,
        host: &str,
        peer: SocketAddr,
        tried: &[SocketAddr],
    ) -> WakeAttempt {
        let target = format!("/internal/spaces/{space_id}/wake");
        tracing::info!(
            target: "neha::gateway",
            event = "gateway.wake.cold",
            space = %space_id,
            upstream = %addr,
            "waking a cold Space before forwarding the request"
        );
        let uri = target
            .parse::<Uri>()
            .expect("a generated wake path is valid");
        let mut headers = HeaderMap::new();
        headers.insert(
            HOST,
            HeaderValue::from_str(host).expect("the Host header is valid"),
        );
        let head = RequestHead {
            method: Method::POST,
            uri,
            headers,
            pool_forwarded: false,
        };
        let response = tokio::time::timeout(
            self.config.cold_wake_timeout,
            self.send(head, Body::empty(), Upstream::http(addr), peer, None),
        )
        .await;
        let response = match response {
            Ok(Ok(response)) => response,
            _ => return WakeAttempt::Failed(StatusCode::BAD_GATEWAY),
        };
        if response.status().is_success() {
            return WakeAttempt::Ready;
        }
        if response.status() == StatusCode::MISDIRECTED_REQUEST {
            let reported = owner_addr_header(response.headers());
            if let Some(owner) = reported
                && !tried.contains(&owner)
                && self
                    .snapshot()
                    .ok()
                    .is_some_and(|snapshot| snapshot.node(compute_pool, owner).is_some())
            {
                return WakeAttempt::Owner(owner);
            }
            return WakeAttempt::Misdirected {
                reported: reported.filter(|owner| !tried.contains(owner)),
            };
        }
        WakeAttempt::Failed(StatusCode::BAD_GATEWAY)
    }

    pub(super) async fn forward_root(&self, request: Request<Body>, peer: SocketAddr) -> Response {
        if self.config.pool_only || self.config.root_upstreams.is_empty() {
            return StatusCode::NOT_FOUND.into_response();
        }
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let replay = root_replay_policy(&parts.method, &body);
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: false,
        };
        let upstream = self.select_root();
        let first_body = if replay != RootReplay::None {
            Body::empty()
        } else {
            Body::from_stream(body.into_data_stream())
        };
        let retry_head = (replay != RootReplay::None).then(|| head.clone());
        let response = self
            .send(head, first_body, upstream.clone(), peer, None)
            .await;
        let error = match response {
            Ok(response) => return self.finish_response(response, on_upgrade).await,
            Err(error) => error,
        };
        tracing::warn!(
            target: "neha::gateway",
            event = "gateway.root.forward_failed",
            upstream = %upstream,
            error = %error.message(),
            connect = %error.is_connect(),
            connection_closed = %error.is_connection_closed(),
            timeout = %error.is_timeout(),
            "the selected root upstream could not answer the request"
        );
        let can_retry = match replay {
            RootReplay::None => false,
            RootReplay::ConnectOnly => error.is_connect(),
            RootReplay::ConnectOrClosed => error.is_root_retryable(),
        };
        let Some(retry_head) = retry_head.filter(|_| can_retry) else {
            return error.status().into_response();
        };
        // A Host Pod roll can refuse new connects or close an idle keep-alive
        // socket before Service endpoints catch up. Replay eligible bodyless
        // requests once after a short jitter, rotating to the next upstream so
        // multi-upstream deployments fail over immediately.
        tokio::time::sleep(self.root_connect_retry_delay()).await;
        let retry_upstream = self.select_root();
        match self
            .send(retry_head, Body::empty(), retry_upstream, peer, None)
            .await
        {
            Ok(response) => self.finish_response(response, on_upgrade).await,
            Err(error) => error.status().into_response(),
        }
    }

    async fn forward_space(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        placement: &SpacePlacement,
        addr: SocketAddr,
        route: RouteKind,
        selector: SpaceSelector<'_>,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let mut body = body;
        let replay = Replay::new(&parts.headers, &mut body);
        let mut head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: false,
        };
        let first_abandoned = Arc::new(AtomicBool::new(false));
        let first_body = match &replay {
            Replay::Empty => Body::empty(),
            Replay::Continue(shared) => Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::clone(&first_abandoned),
            )),
            Replay::Never => Body::from_stream(body.into_data_stream()),
        };
        let continue_gate = match &replay {
            Replay::Continue(shared) => Some(Arc::clone(&shared.gate)),
            Replay::Empty | Replay::Never => None,
        };
        let mut answered = addr;
        let mut before_snapshot = self.snapshot_fetched_at();
        let first = match self
            .send(
                head.clone(),
                first_body,
                Upstream::http(addr),
                peer,
                continue_gate.clone(),
            )
            .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(
                    target: "neha::gateway",
                    event = "gateway.space.forward_failed",
                    space = %placement.id,
                    upstream = %addr,
                    error = %error.message(),
                    connect = %error.is_connect(),
                    timeout = %error.is_timeout(),
                    "the selected Space Pod could not receive the request"
                );
                if !error.is_connect() {
                    return error.status().into_response();
                }
                let replayable = match &replay {
                    Replay::Empty => true,
                    Replay::Continue(shared) => !shared.started.load(Ordering::SeqCst),
                    Replay::Never => false,
                };
                if !replayable {
                    return StatusCode::BAD_GATEWAY.into_response();
                }
                let host = match single_host(&head.headers) {
                    Ok(host) => host,
                    Err(status) => return status.into_response(),
                };
                let target = match self
                    .connection_retry_target(
                        SpaceRouteCtx {
                            selector,
                            route,
                            host: &host,
                            peer,
                        },
                        placement,
                        addr,
                    )
                    .await
                {
                    Ok(target) => target,
                    Err(status) => return status.into_response(),
                };
                let Some(retry_body) = connection_retry_body(&replay, &mut head, &first_abandoned)
                else {
                    return StatusCode::BAD_GATEWAY.into_response();
                };
                answered = target;
                before_snapshot = self.snapshot_fetched_at();
                match self
                    .send(head.clone(), retry_body, Upstream::http(target), peer, None)
                    .await
                {
                    Ok(response) => response,
                    Err(error) => return error.status().into_response(),
                }
            }
        };
        // A connection retry may still answer 421. One replay remains, and the
        // 421 target comes from a validated owner or a single-flight refresh.
        if first.status() != StatusCode::MISDIRECTED_REQUEST {
            return self.finish_response(first, on_upgrade).await;
        }
        let misdirected_at = Instant::now();
        let current = match self.snapshot() {
            Ok(snapshot) => snapshot,
            Err(status) => return status.into_response(),
        };
        let retry_body = match &replay {
            Replay::Empty => Some(Body::empty()),
            Replay::Continue(shared) if shared.can_retry_after_421() => Some(Body::new(
                ReplayBody::new(Arc::clone(shared), Arc::new(AtomicBool::new(false))),
            )),
            Replay::Continue(_) | Replay::Never => None,
        };
        let reported = owner_addr_header(first.headers()).filter(|owner| *owner != answered);
        let target = match self
            .valid_owner(first.headers(), &current, &placement.compute_pool)
            .filter(|owner| *owner != answered)
        {
            // The fast path: the answer already names a live Pod other than
            // the one that just rejected the request, so no directory read is
            // spent on a handover.
            Some(owner) => {
                self.remember_owner(placement, &current, owner);
                Ok(owner)
            }
            None => {
                // Headerless, self-referential, or unknown owner: this Pod was
                // handed the Space away. Drop only the remembered owner: a
                // concurrent request may already have cached a fresh placement
                // with the new owner, which the single-flight refresh reuses
                // instead of spending another directory read or waking it. A
                // forged address is never contacted.
                self.forget_remembered_owner(placement.id);
                let host = match single_host(&head.headers) {
                    Ok(host) => host,
                    Err(status) => return status.into_response(),
                };
                self.misdirected_target(
                    SpaceRouteCtx {
                        selector,
                        route,
                        host: &host,
                        peer,
                    },
                    placement,
                    MisdirectedReport {
                        answered,
                        before_snapshot,
                        misdirected_at,
                        reported_owner: reported,
                    },
                )
                .await
            }
        };
        // A streamed body cannot be replayed. The refresh above still heals
        // routing for the client's next attempt, so keep the standard answer.
        let Some(retry_body) = retry_body else {
            return self.finish_response(first, on_upgrade).await;
        };
        let target = match target {
            Ok(target) => target,
            Err(status) => return status.into_response(),
        };
        if let Replay::Continue(_) = &replay {
            first_abandoned.store(true, Ordering::SeqCst);
        }
        drop(first);
        if let Replay::Continue(shared) = &replay {
            // The original client's 100-continue handshake belongs to the
            // Gateway. A retry must not wait for a second backend handshake:
            // open the gate and let the Gateway server answer the client
            // when it starts polling the shared request body.
            shared.gate.allowed.store(true, Ordering::SeqCst);
            head.headers.remove(EXPECT);
        }
        let second = match self
            .send(head, retry_body, Upstream::http(target), peer, None)
            .await
        {
            Ok(response) => response,
            Err(error) => return error.status().into_response(),
        };
        self.finish_response(second, on_upgrade).await
    }

    /// Recomputes one failed connection's destination from a fresh directory.
    async fn connection_retry_target(
        &self,
        ctx: SpaceRouteCtx<'_>,
        placement: &SpacePlacement,
        failed_addr: SocketAddr,
    ) -> Result<SocketAddr, StatusCode> {
        let SpaceRouteCtx {
            selector, route, ..
        } = ctx;
        self.refresh_nodes()
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current = self.snapshot().map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current_placement = match self
            .lookup_space(selector, true)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?
        {
            Some(placement) => placement,
            None if matches!(
                route,
                RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
            ) =>
            {
                return Err(StatusCode::NOT_FOUND);
            }
            None => return Err(StatusCode::BAD_GATEWAY),
        };
        if !current_placement.active
            && matches!(
                route,
                RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
            )
        {
            return Err(StatusCode::NOT_FOUND);
        }
        let owner = resolve_placement_owner(&current_placement, &current);
        if let Some(owner) = owner {
            if owner == failed_addr {
                self.forget_remembered_owner(placement.id);
                return Err(StatusCode::BAD_GATEWAY);
            }
            self.remember_owner(&current_placement, &current, owner);
            return Ok(owner);
        }
        self.forget_remembered_owner(placement.id);
        self.fallback_target(ctx, &current_placement, &current, Some(failed_addr))
            .await
    }

    /// Recomputes one misdirected request's destination.
    ///
    /// The answering Pod handed the Space to another Pod, so the directory is
    /// read once (per-source cooldown-limited and single-flight) before
    /// choosing the new owner or a rendezvous-selected Pod the Gateway wakes.
    async fn misdirected_target(
        &self,
        ctx: SpaceRouteCtx<'_>,
        placement: &SpacePlacement,
        report: MisdirectedReport,
    ) -> Result<SocketAddr, StatusCode> {
        let SpaceRouteCtx {
            selector, route, ..
        } = ctx;
        let answered = report.answered;
        let refreshed = self
            .refresh_after_misdirected(selector, placement.id, report)
            .await
            .map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current = self.snapshot().map_err(|_| StatusCode::BAD_GATEWAY)?;
        let current_placement = match refreshed {
            MisdirectedRefresh::Found(placement) => placement,
            MisdirectedRefresh::NotFound => {
                return Err(
                    if matches!(
                        route,
                        RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
                    ) {
                        StatusCode::NOT_FOUND
                    } else {
                        StatusCode::BAD_GATEWAY
                    },
                );
            }
            MisdirectedRefresh::CooldownCacheMiss => placement.clone(),
        };
        if !current_placement.active
            && matches!(
                route,
                RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage
            )
        {
            return Err(StatusCode::NOT_FOUND);
        }
        if let Some(owner) = resolve_placement_owner(&current_placement, &current)
            && owner != answered
        {
            self.remember_owner(&current_placement, &current, owner);
            return Ok(owner);
        }
        self.fallback_target(ctx, &current_placement, &current, Some(answered))
            .await
    }

    /// Chooses the fallback destination when no valid owner remains.
    ///
    /// Internal control has nothing to forward, activation picks the
    /// rendezvous Pod directly, and public traffic wakes it first. The Pod
    /// that failed is always excluded.
    async fn fallback_target(
        &self,
        ctx: SpaceRouteCtx<'_>,
        placement: &SpacePlacement,
        current: &NodeSnapshot,
        exclude: Option<SocketAddr>,
    ) -> Result<SocketAddr, StatusCode> {
        let SpaceRouteCtx {
            selector,
            route,
            host,
            peer,
        } = ctx;
        match route {
            RouteKind::InternalControl => Err(StatusCode::NO_CONTENT),
            RouteKind::InternalMemberProvision => Err(StatusCode::SERVICE_UNAVAILABLE),
            RouteKind::InternalActivation | RouteKind::InternalPoolNode => rendezvous_excluding(
                &placement.id.to_string(),
                &placement.compute_pool,
                current,
                exclude.as_slice(),
            )
            .ok_or(StatusCode::SERVICE_UNAVAILABLE),
            RouteKind::Public | RouteKind::PublicSingle | RouteKind::PublicPage => {
                let node = rendezvous_excluding(
                    &placement.id.to_string(),
                    &placement.compute_pool,
                    current,
                    exclude.as_slice(),
                )
                .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                match self
                    .wake(selector, placement, node, host, peer, exclude.as_slice())
                    .await
                {
                    WakeOutcome::Ready(addr) => {
                        if let Ok(latest) = self.snapshot() {
                            self.remember_owner(placement, &latest, addr);
                        }
                        Ok(addr)
                    }
                    WakeOutcome::Owner(owner) if Some(owner) != exclude => {
                        if let Ok(latest) = self.snapshot() {
                            self.remember_owner(placement, &latest, owner);
                        }
                        Ok(owner)
                    }
                    WakeOutcome::Owner(_) => Err(StatusCode::BAD_GATEWAY),
                    WakeOutcome::Failed(status) => Err(status),
                }
            }
        }
    }

    pub(super) async fn send(
        &self,
        head: RequestHead,
        body: Body,
        upstream: Upstream,
        peer: SocketAddr,
        continue_gate: Option<Arc<ContinueGate>>,
    ) -> Result<hyper::Response<Incoming>, SendError> {
        let host = single_host(&head.headers)
            .map_err(|_| SendError::Other("the request has no valid Host header".to_owned()))?;
        let target = raw_target(&head.uri);
        let (client_ip, proto) = forwarded(&self.config, peer, &head.headers);
        let mut headers = end_to_end_headers(&head.headers);
        if head.pool_forwarded {
            headers.insert(POOL_FORWARDED_HEADER, HeaderValue::from_static("1"));
        }
        headers.insert(
            HOST,
            HeaderValue::from_str(&host).expect("the Host header is valid"),
        );
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_str(&client_ip.to_string()).expect("an IP address is a header value"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static(proto));
        let signature = self.signature.sign(head.method.as_str(), &target, &host);
        headers.insert(
            SIGNATURE_HEADER,
            HeaderValue::from_str(&signature).expect("a signature is a header value"),
        );
        if is_websocket_upgrade(&head.headers) {
            headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
            headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        }
        let uri = Uri::builder()
            .scheme(upstream.scheme)
            .authority(upstream.authority.as_str())
            .path_and_query(target)
            .build()
            .map_err(|error| SendError::Other(format!("invalid upstream target: {error}")))?;
        let start = Instant::now();
        let progress = Arc::new(BodyProgress::new(start));
        let body = Body::new(ProgressBody::new(body, Arc::clone(&progress)));
        let mut request = hyper::Request::new(body);
        *request.method_mut() = head.method;
        *request.uri_mut() = uri;
        *request.version_mut() = Version::HTTP_11;
        *request.headers_mut() = headers;
        if let Some(gate) = continue_gate {
            let progress = Arc::clone(&progress);
            hyper::ext::on_informational(&mut request, move |response| {
                if response.status() == StatusCode::CONTINUE {
                    if !gate.upstream_continued.swap(true, Ordering::SeqCst) {
                        progress.record();
                    }
                    gate.allowed.store(true, Ordering::SeqCst);
                    gate.notify.notify_one();
                }
            });
        }
        let timeout = self.config.response_header_timeout;
        let mut deadline = start + timeout;
        let mut response = std::pin::pin!(self.client.request(request));
        loop {
            tokio::select! {
                result = &mut response => {
                    return result.map_err(classify_client_error);
                }
                () = tokio::time::sleep_until(deadline) => {
                    let latest = progress.deadline(timeout);
                    if Instant::now() < latest {
                        deadline = latest;
                        continue;
                    }
                    return Err(SendError::Timeout);
                }
            }
        }
    }

    fn valid_owner(
        &self,
        headers: &HeaderMap,
        snapshot: &NodeSnapshot,
        compute_pool: &str,
    ) -> Option<SocketAddr> {
        owner_addr_header(headers).filter(|addr| snapshot.node(compute_pool, *addr).is_some())
    }

    /// Routes a request whose Space belongs to another compute pool, or rejects
    /// a loop when a trusted, signed request already crossed a pool boundary.
    async fn forward_remote_or_loop(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        placement: &SpacePlacement,
    ) -> Response {
        if self.trusted_pool_forwarded(&request, peer) {
            tracing::warn!(
                target: "neha::gateway",
                event = "gateway.pool.forward_loop",
                space = %placement.id,
                pool = %placement.compute_pool,
                "refusing a forwarded request whose compute pool is still remote"
            );
            return StatusCode::BAD_GATEWAY.into_response();
        }
        let Some(upstream) = self.select_pool_gateway(&placement.compute_pool) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        self.forward_pool(request, peer, placement, upstream).await
    }

    /// Forwards one request to a remote compute-pool Gateway over HTTP or HTTPS.
    ///
    /// Bodies stream through, WebSocket upgrades tunnel through the pooled
    /// HTTPS client, and a connect or upstream failure stays a Gateway error
    /// with no fallback to a local Pod.
    async fn forward_pool(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        placement: &SpacePlacement,
        upstream: PoolGatewayUrl,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let mut body = body;
        let replay = Replay::new(&parts.headers, &mut body);
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: true,
        };
        let first_body = match &replay {
            Replay::Empty => Body::empty(),
            Replay::Continue(shared) => Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::new(AtomicBool::new(false)),
            )),
            Replay::Never => Body::from_stream(body.into_data_stream()),
        };
        let continue_gate = match &replay {
            Replay::Continue(shared) => Some(Arc::clone(&shared.gate)),
            Replay::Empty | Replay::Never => None,
        };
        let target = Upstream::from_pool_gateway(&upstream);
        match self
            .send(head, first_body, target, peer, continue_gate)
            .await
        {
            Ok(response) => self.finish_response(response, on_upgrade).await,
            Err(error) => {
                tracing::warn!(
                    target: "neha::gateway",
                    event = "gateway.pool.forward_failed",
                    space = %placement.id,
                    pool = %placement.compute_pool,
                    upstream = %upstream.authority,
                    error = %error.message(),
                    connect = %error.is_connect(),
                    timeout = %error.is_timeout(),
                    "the remote compute-pool Gateway could not receive the request"
                );
                error.status().into_response()
            }
        }
    }

    /// Delivers one internal control request to the exact Pod named by
    /// `target_pod` in the Space's compute pool, without owner lookup, wake, or
    /// cold-control fallback. A dead Pod returns 503 instead of a false 204.
    async fn forward_exact_node(
        &self,
        request: Request<Body>,
        peer: SocketAddr,
        addr: SocketAddr,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let on_upgrade = parts.extensions.get::<HyperOnUpgrade>().cloned();
        let mut body = body;
        let replay = Replay::new(&parts.headers, &mut body);
        let head = RequestHead {
            method: parts.method,
            uri: parts.uri,
            headers: parts.headers,
            pool_forwarded: false,
        };
        let first_body = match &replay {
            Replay::Empty => Body::empty(),
            Replay::Continue(shared) => Body::new(ReplayBody::new(
                Arc::clone(shared),
                Arc::new(AtomicBool::new(false)),
            )),
            Replay::Never => Body::from_stream(body.into_data_stream()),
        };
        let continue_gate = match &replay {
            Replay::Continue(shared) => Some(Arc::clone(&shared.gate)),
            Replay::Empty | Replay::Never => None,
        };
        match self
            .send(head, first_body, Upstream::http(addr), peer, continue_gate)
            .await
        {
            Ok(response) => self.finish_response(response, on_upgrade).await,
            Err(error) => {
                tracing::warn!(
                    target: "neha::gateway",
                    event = "gateway.internal_target_pod_failed",
                    upstream = %addr,
                    error = %error.message(),
                    connect = %error.is_connect(),
                    timeout = %error.is_timeout(),
                    "the target_pod control request could not reach the Pod"
                );
                if error.is_connect() {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    error.status().into_response()
                }
            }
        }
    }

    async fn finish_response(
        &self,
        mut response: hyper::Response<Incoming>,
        on_upgrade: Option<HyperOnUpgrade>,
    ) -> Response {
        let status = response.status();
        let backend_upgrade = hyper::upgrade::on(&mut response);
        let headers = end_to_end_headers(response.headers());
        if status == StatusCode::SWITCHING_PROTOCOLS {
            let Some(on_upgrade) = on_upgrade else {
                return StatusCode::BAD_GATEWAY.into_response();
            };
            let mut headers = headers;
            headers.insert(CONNECTION, HeaderValue::from_static("Upgrade"));
            headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
            let idle = self.config.websocket_idle_timeout;
            let shutdown = self.tunnel_shutdown.subscribe();
            self.spawn_tunnel(async move {
                if let Err(error) = tunnel(on_upgrade, backend_upgrade, idle, shutdown).await {
                    tracing::debug!(
                        target: "neha::gateway",
                        event = "gateway.tunnel_failed",
                        error = %error,
                        "an upgraded connection failed"
                    );
                }
            });
            let mut response = Response::new(Body::empty());
            *response.status_mut() = status;
            *response.headers_mut() = headers;
            return response;
        }
        let mut response =
            Response::new(Body::from_stream(response.into_body().into_data_stream()));
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        response
    }
}

enum WakeOutcome {
    /// The named Pod accepted the wake and can serve the request.
    Ready(SocketAddr),
    Owner(SocketAddr),
    Failed(StatusCode),
}

enum WakeAttempt {
    Ready,
    Owner(SocketAddr),
    /// The Pod answered `421` without naming an untried owner the snapshot knows.
    Misdirected {
        reported: Option<SocketAddr>,
    },
    Failed(StatusCode),
}

#[derive(Debug)]
pub(super) enum SendError {
    /// The connector failed before Hyper could write the request head or body.
    Connect,
    /// An upstream connection closed or reset before response headers arrived
    /// (pooled keep-alive or fresh socket; request bytes may already have been
    /// written).
    ConnectionClosed(String),
    /// The upstream did not send response headers before the idle header deadline.
    Timeout,
    Other(String),
}

impl SendError {
    fn is_connect(&self) -> bool {
        matches!(self, Self::Connect)
    }

    fn is_connection_closed(&self) -> bool {
        matches!(self, Self::ConnectionClosed(_))
    }

    fn is_root_retryable(&self) -> bool {
        matches!(self, Self::Connect | Self::ConnectionClosed(_))
    }

    fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout)
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Connect | Self::ConnectionClosed(_) | Self::Other(_) => StatusCode::BAD_GATEWAY,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Connect => "upstream connection failed",
            Self::Timeout => "upstream response headers timed out",
            Self::ConnectionClosed(message) | Self::Other(message) => message,
        }
    }
}

fn classify_client_error(error: hyper_util::client::legacy::Error) -> SendError {
    if error.is_connect() {
        return SendError::Connect;
    }
    if is_closed_before_response(&error) {
        return SendError::ConnectionClosed(error.to_string());
    }
    SendError::Other(error.to_string())
}

fn is_closed_before_response(error: &hyper_util::client::legacy::Error) -> bool {
    use std::error::Error as _;

    let Some(hyper_error) = error
        .source()
        .and_then(|source| source.downcast_ref::<hyper::Error>())
    else {
        return false;
    };
    if hyper_error.is_incomplete_message() || hyper_error.is_closed() || hyper_error.is_canceled() {
        return true;
    }
    hyper_error
        .source()
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .is_some_and(|io| {
            matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            )
        })
}
