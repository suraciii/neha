//! Compute-pool isolation, cross-pool forwarding, and exact internal control.

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as AxumMessage, WebSocketUpgrade};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::cluster::GatewaySignature;
use neha::id::Id;
use neha_gateway::{ClusterNode, ClusterSnapshot, PoolGatewayUrl};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Message as ClientMessage, Role};
use uuid::Uuid;

use crate::support::*;

const INTERNAL_HOST: &str = "gateway.internal:7337";
const OWNER_HEADER: &str = "x-neha-owner-addr";

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    target: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

struct Backend {
    server: TestServer,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl Backend {
    fn addr(&self) -> SocketAddr {
        self.server.addr
    }

    fn hits(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn recorded(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

async fn record(requests: &Arc<Mutex<Vec<Recorded>>>, request: Request<Body>) -> Recorded {
    let method = request.method().to_string();
    let target = request.uri().path_and_query().map_or_else(
        || request.uri().path().to_owned(),
        |value| value.as_str().to_owned(),
    );
    let headers = request.headers().clone();
    let body = axum::body::to_bytes(request.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    let recorded = Recorded {
        method,
        target,
        headers,
        body,
    };
    requests.lock().unwrap().push(recorded.clone());
    recorded
}

async fn backend_with(
    response: impl Fn(&Recorded) -> (StatusCode, String) + Send + Sync + 'static,
) -> Backend {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::clone(&requests);
    let response = Arc::new(response);
    let app = Router::new().fallback(move |request: Request<Body>| {
        let state = Arc::clone(&state);
        let response = Arc::clone(&response);
        async move {
            let recorded = record(&state, request).await;
            let (status, body) = response(&recorded);
            (status, body).into_response()
        }
    });
    Backend {
        server: server(app).await,
        requests,
    }
}

async fn backend() -> Backend {
    backend_with(|_| (StatusCode::OK, "ok".to_owned())).await
}

async fn wake_backend() -> Backend {
    backend_with(|request| {
        if request.target.ends_with("/wake") {
            (StatusCode::NO_CONTENT, String::new())
        } else {
            (StatusCode::OK, "ok".to_owned())
        }
    })
    .await
}

fn refused_addr() -> (socket2::Socket, SocketAddr) {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )
    .unwrap();
    socket
        .bind(&SocketAddr::from(([127, 0, 0, 1], 0)).into())
        .unwrap();
    let address = socket.local_addr().unwrap().as_socket().unwrap();
    (socket, address)
}

fn signed_internal(target: &str) -> String {
    GatewaySignature::new(SECRET).sign("POST", target, INTERNAL_HOST)
}

async fn post_internal(gateway: SocketAddr, target: &str) -> (StatusCode, String) {
    let response = reqwest::Client::new()
        .post(format!("http://{gateway}{target}"))
        .header("host", INTERNAL_HOST)
        .header("x-neha-gateway-signature", signed_internal(target))
        .body("{}")
        .send()
        .await
        .unwrap();
    let status = response.status();
    (status, response.text().await.unwrap())
}

/// Replicates `Hosting::signed_internal_post`: the Host signs the exact
/// path+query target and Host header it sends, with no base-path prefix.
async fn post_host_control(
    gateway: SocketAddr,
    target: &str,
    host: &str,
    secret: &[u8],
) -> StatusCode {
    let signature = GatewaySignature::new(secret).sign("POST", target, host);
    reqwest::Client::new()
        .post(format!("http://{gateway}{target}"))
        .header("host", host)
        .header("x-neha-gateway-signature", signature)
        .header("content-type", "application/json")
        .body("{\"epoch\":7}")
        .send()
        .await
        .unwrap()
        .status()
}

fn edge_forwarding_to(pool: SocketAddr) -> neha_gateway::Config {
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned()];
    config.compute_pool_gateways = HashMap::from([(
        "pool-b".to_owned(),
        vec![PoolGatewayUrl::parse(&format!("http://{pool}")).unwrap()],
    )]);
    config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    config
}

fn pool_gateway_config(secret: &[u8], trusted_edge: bool) -> neha_gateway::Config {
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-b".to_owned()];
    config.pool_only = true;
    config.secret = secret.to_vec();
    config.trusted_proxies = if trusted_edge {
        vec!["127.0.0.1/32".parse().unwrap()]
    } else {
        Vec::new()
    };
    config
}

async fn ws_echo(websocket: WebSocketUpgrade) -> Response {
    websocket.on_upgrade(|mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, AxumMessage::Text(_) | AxumMessage::Binary(_))
                && socket.send(message).await.is_err()
            {
                break;
            }
        }
    })
}

async fn raw_websocket(
    addr: SocketAddr,
    path: &str,
    host: &str,
) -> WebSocketStream<tokio::net::TcpStream> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        stream.read_exact(&mut byte).await.unwrap();
        response.push(byte[0]);
        if response.ends_with(b"\r\n\r\n") {
            break;
        }
        assert!(response.len() < 16 * 1024);
    }
    assert!(response.starts_with(b"HTTP/1.1 101"), "{response:?}");
    WebSocketStream::from_raw_socket(stream, Role::Client, None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn compute_pool_isolation_never_contacts_foreign_pool_nodes() {
    let backend = backend().await;
    let space_a = Id::new();
    let space_b = Id::new();
    // Both pools share the same Pod address, like overlapping K8s Pod CIDRs.
    let shared = backend.addr();
    let placement_a = placement_in_pool("pool-a", space_a, Some(shared));
    let placement_b = placement_in_pool("pool-b", space_b, Some(shared));
    let snapshot = ClusterSnapshot {
        active: HashMap::from([
            ("alpha".to_owned(), placement_a.clone()),
            ("beta".to_owned(), placement_b.clone()),
        ]),
        by_id: HashMap::from([(space_a, placement_a), (space_b, placement_b)]),
        nodes: vec![
            node_in_pool("pool-a", shared, false),
            node_in_pool("pool-b", shared, false),
        ],
    };
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned()];
    let (gateway, directory) = gateway_with_config(config, snapshot).await;
    let client = reqwest::Client::new();

    let response = client
        .get(format!("http://{}/api/a", gateway.addr))
        .header("host", "alpha.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(backend.hits(), 1);

    let response = client
        .get(format!("http://{}/api/b", gateway.addr))
        .header("host", "beta.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a remote pool without a gateway mapping fails closed"
    );
    assert_eq!(
        backend.hits(),
        1,
        "the foreign pool Space must never reach the shared local address"
    );

    // Pool-a disappears while pool-b still advertises the same SocketAddr.
    let dead_owner = placement_in_pool("pool-a", space_a, Some(shared));
    directory.set(ClusterSnapshot {
        active: HashMap::from([("alpha".to_owned(), dead_owner.clone())]),
        by_id: HashMap::from([(space_a, dead_owner)]),
        nodes: vec![node_in_pool("pool-b", shared, false)],
    });
    gateway.refresh().await.unwrap();
    let response = client
        .get(format!("http://{}/api/a", gateway.addr))
        .header("host", "alpha.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "an empty local pool must not borrow a foreign pool node at the same address"
    );
    assert_eq!(backend.hits(), 1);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_from_another_local_pool_is_never_contacted() {
    let foreign = backend().await;
    let local_a = wake_backend().await;
    let local_c = wake_backend().await;
    let space: Id = SPACE.parse().unwrap();
    let placement = placement_in_pool("pool-a", space, Some(foreign.addr()));
    let snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement)]),
        nodes: vec![
            node_in_pool("pool-a", local_a.addr(), false),
            node_in_pool("pool-b", foreign.addr(), false),
            node_in_pool("pool-a", local_c.addr(), false),
        ],
    };
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;

    let response = reqwest::Client::new()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        foreign.hits(),
        0,
        "an owner Pod in another compute pool is never contacted"
    );
    assert_eq!(
        local_a.hits() + local_c.hits(),
        2,
        "the cold Space wakes and forwards inside pool-a"
    );
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_addr_header_from_another_pool_is_rejected() {
    let foreign = backend().await;
    let fallback = wake_backend().await;
    let foreign_addr = foreign.addr().to_string();
    let redirect = server(Router::new().fallback(move |_request: Request<Body>| {
        let foreign_addr = foreign_addr.clone();
        async move {
            Response::builder()
                .status(StatusCode::MISDIRECTED_REQUEST)
                .header(OWNER_HEADER, foreign_addr)
                .body(Body::empty())
                .unwrap()
        }
    }))
    .await;
    let space: Id = SPACE.parse().unwrap();
    let placement = placement_in_pool("pool-a", space, Some(redirect.addr));
    let snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement)]),
        nodes: vec![
            node_in_pool("pool-a", redirect.addr, false),
            node_in_pool("pool-b", foreign.addr(), false),
            node_in_pool("pool-a", fallback.addr(), false),
        ],
    };
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;

    let response = reqwest::Client::new()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        foreign.hits(),
        0,
        "a 421 owner header naming another pool is never contacted"
    );
    assert_eq!(
        fallback.hits(),
        2,
        "the misdirected request wakes and reroutes to a pool-a Pod"
    );
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cross_pool_https_http_websocket_and_loop_protection() {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let state = Arc::clone(&recorded);
    let backend = server(Router::new().route("/api/socket", get(ws_echo)).fallback(
        move |request: Request<Body>| {
            let state = Arc::clone(&state);
            async move {
                let recorded = record(&state, request).await;
                let custom = recorded
                    .headers
                    .get("x-custom")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default();
                let body = String::from_utf8_lossy(&recorded.body);
                (
                    StatusCode::OK,
                    format!(
                        "{}|{}|{}|{}",
                        recorded.method, recorded.target, custom, body
                    ),
                )
            }
        },
    ))
    .await;
    let space: Id = SPACE.parse().unwrap();
    let target_node = ClusterNode {
        pod_id: Uuid::new_v4(),
        addr: backend.addr,
        draining: false,
        compute_pool: "pool-b".to_owned(),
    };
    let placement = placement_in_pool("pool-b", space, Some(backend.addr));
    let pool_b_snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement.clone())]),
        nodes: vec![target_node.clone()],
    };
    let mut pool_b_config = base_config(Vec::new());
    pool_b_config.local_compute_pools = vec!["pool-b".to_owned()];
    pool_b_config.pool_only = true;
    pool_b_config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    let (pool_b, _pool_b_directory) = gateway_with_config(pool_b_config, pool_b_snapshot).await;
    let tls = tls_terminator(pool_b.addr).await;
    let pool_b_url = format!("https://127.0.0.1:{}", tls.addr.port());

    let edge_snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement)]),
        nodes: Vec::new(),
    };
    let mut edge_config = base_config(Vec::new());
    edge_config.local_compute_pools = vec!["pool-a".to_owned()];
    edge_config.compute_pool_gateways = HashMap::from([(
        "pool-b".to_owned(),
        vec![PoolGatewayUrl::parse(&pool_b_url).unwrap()],
    )]);
    edge_config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    let (edge, _edge_directory) = gateway_with_config_and_tls(
        edge_config,
        edge_snapshot.clone(),
        Some(tls_client_config()),
    )
    .await;
    let client = reqwest::Client::new();
    // An Edge Gateway whose local pool is empty stays ready while it forwards.
    let response = client
        .get(format!("http://{}/readyz", edge.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "an empty local pool snapshot must not fail readiness"
    );

    // HTTP over the HTTPS pool link; a forged header is stripped, not trusted.
    let forged_signature =
        GatewaySignature::new(SECRET).sign("GET", "/api/echo?x=1", "space.neha.example");
    let response = client
        .post(format!("http://{}/api/echo?x=1&y=2", edge.addr))
        .header("host", "space.neha.example")
        .header("x-custom", "kept")
        .header("x-neha-pool-forwarded", "1")
        .header("x-neha-gateway-signature", forged_signature)
        .body("hello-body")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.text().await.unwrap(),
        "POST|/api/echo?x=1&y=2|kept|hello-body"
    );
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/api/echo?x=1&y=2");
        assert_eq!(request.headers.get("host").unwrap(), "space.neha.example");
        assert_eq!(request.headers.get("x-custom").unwrap(), "kept");
        assert_eq!(request.body, b"hello-body");
        assert!(
            request.headers.get("x-neha-pool-forwarded").is_none(),
            "a client pool-forwarded header never crosses a Gateway"
        );
    }

    // A valid signature from a peer that is not a trusted proxy is still not
    // enough to trust the forwarded marker, and the marker is stripped.
    let mut untrusted_edge_config = base_config(Vec::new());
    untrusted_edge_config.local_compute_pools = vec!["pool-a".to_owned()];
    untrusted_edge_config.compute_pool_gateways = HashMap::from([(
        "pool-b".to_owned(),
        vec![PoolGatewayUrl::parse(&pool_b_url).unwrap()],
    )]);
    let (untrusted_edge, _untrusted_directory) = gateway_with_config_and_tls(
        untrusted_edge_config,
        edge_snapshot,
        Some(tls_client_config()),
    )
    .await;
    let untrusted_target = "/api/untrusted";
    let untrusted_signature =
        GatewaySignature::new(SECRET).sign("GET", untrusted_target, "space.neha.example");
    let response = client
        .get(format!("http://{}{untrusted_target}", untrusted_edge.addr))
        .header("host", "space.neha.example")
        .header("x-neha-pool-forwarded", "1")
        .header("x-neha-gateway-signature", untrusted_signature)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "an untrusted peer can never trigger the loop guard"
    );
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].target, untrusted_target);
        assert!(requests[1].headers.get("x-neha-pool-forwarded").is_none());
    }
    untrusted_edge.shutdown().await;

    // A trusted, validly signed forwarded request whose pool is still remote
    // is a real loop and returns 502 without forwarding again.
    let loop_target = "/api/loop?z=1";
    let loop_signature =
        GatewaySignature::new(SECRET).sign("GET", loop_target, "space.neha.example");
    let response = client
        .get(format!("http://{}{loop_target}", edge.addr))
        .header("host", "space.neha.example")
        .header("x-neha-pool-forwarded", "1")
        .header("x-neha-gateway-signature", loop_signature)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        recorded.lock().unwrap().len(),
        2,
        "a loop is refused before forwarding"
    );

    // WebSocket upgrade tunnels through the HTTPS pool link.
    let mut websocket = raw_websocket(edge.addr, "/api/socket", "space.neha.example").await;
    websocket
        .send(ClientMessage::Text("over-tls".into()))
        .await
        .unwrap();
    assert_eq!(
        websocket.next().await.unwrap().unwrap(),
        ClientMessage::Text("over-tls".into())
    );
    websocket.close(None).await.unwrap();

    // Internal control with ?target_pod crosses the same pool link and reaches
    // the exact pool-b Pod.
    let internal_target = format!(
        "/internal/spaces/{space}/freeze?target_pod={}",
        target_node.pod_id
    );
    let status = client
        .post(format!("http://{}{internal_target}", edge.addr))
        .header("host", INTERNAL_HOST)
        .header(
            "x-neha-gateway-signature",
            signed_internal(&internal_target),
        )
        .body("{}")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].method, "POST");
        assert_eq!(requests[2].target, internal_target);
    }

    // Pool-only Gateways serve Space traffic and probes but never a Host root.
    for path in [
        "/",
        "/api/host/setup",
        "/api/host/config",
        "/console",
        "/setup",
        "/metrics",
    ] {
        let response = client
            .get(format!("http://{}{path}", pool_b.addr))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    for path in ["/healthz", "/readyz"] {
        let response = client
            .get(format!("http://{}{path}", pool_b.addr))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    let response = client
        .get(format!("http://{}/api/me", pool_b.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    edge.shutdown().await;
    pool_b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn internal_target_pod_control_is_exact_and_never_fakes_success() {
    let first = backend().await;
    let second = backend().await;
    let foreign = backend().await;
    let (_, dead_addr) = refused_addr();
    let space: Id = SPACE.parse().unwrap();
    let first_node = node_in_pool("pool-a", first.addr(), false);
    let second_node = node_in_pool("pool-a", second.addr(), false);
    let foreign_node = node_in_pool("pool-b", foreign.addr(), false);
    let dead_node = node_in_pool("pool-a", dead_addr, false);
    let placement = placement_in_pool("pool-a", space, None);
    let snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement)]),
        nodes: vec![
            first_node.clone(),
            second_node.clone(),
            foreign_node.clone(),
            dead_node.clone(),
        ],
    };
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned()];
    config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;

    let target = format!(
        "/internal/spaces/{space}/freeze?target_pod={}",
        second_node.pod_id
    );
    let (status, _) = post_internal(gateway.addr, &target).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an exact target_pod is reachable after the lease owner was cleared"
    );
    assert_eq!(first.hits(), 0);
    assert_eq!(second.hits(), 1);
    assert_eq!(second.recorded()[0].target, target);

    let missing = format!(
        "/internal/spaces/{space}/freeze?target_pod={}",
        Uuid::new_v4()
    );
    assert_eq!(
        post_internal(gateway.addr, &missing).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    let foreign_target = format!(
        "/internal/spaces/{space}/freeze?target_pod={}",
        foreign_node.pod_id
    );
    assert_eq!(
        post_internal(gateway.addr, &foreign_target).await.0,
        StatusCode::SERVICE_UNAVAILABLE,
        "a target_pod outside the placement compute pool is refused"
    );
    assert_eq!(foreign.hits(), 0);

    let dead_target = format!(
        "/internal/spaces/{space}/freeze?target_pod={}",
        dead_node.pod_id
    );
    assert_eq!(
        post_internal(gateway.addr, &dead_target).await.0,
        StatusCode::SERVICE_UNAVAILABLE,
        "a dead target_pod returns 503 instead of a false 204"
    );

    for invalid in [
        format!("/internal/spaces/{space}/freeze?target_pod=not-a-uuid"),
        format!(
            "/internal/spaces/{space}/freeze?target_pod={0}&target_pod={0}",
            second_node.pod_id
        ),
    ] {
        assert_eq!(
            post_internal(gateway.addr, &invalid).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        second.hits(),
        1,
        "no request reached a Pod through the invalid selectors"
    );
    assert_eq!(first.hits(), 0);
    gateway.shutdown().await;
}

/// A newly registered Pod can appear in `cluster_nodes` before the periodic
/// membership refresh; a `?target_pod` control request refreshes once and
/// reaches it instead of returning a false 503.
#[tokio::test(flavor = "multi_thread")]
async fn internal_target_pod_refreshes_membership_for_a_newly_registered_pod() {
    let new_pod = backend().await;
    let space: Id = SPACE.parse().unwrap();
    let placement = placement_in_pool("default", space, None);
    let initial = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement.clone())]),
        nodes: Vec::new(),
    };
    let mut config = base_config(Vec::new());
    config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    let (gateway, directory) = gateway_with_config(config, initial).await;
    let new_node = node(new_pod.addr(), false);
    directory.set(ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement)]),
        nodes: vec![new_node.clone()],
    });

    let target = format!(
        "/internal/spaces/{space}/freeze?target_pod={}",
        new_node.pod_id
    );
    assert_eq!(
        post_internal(gateway.addr, &target).await.0,
        StatusCode::OK,
        "the target_pod miss refreshes membership and reaches the new Pod"
    );
    assert_eq!(new_pod.hits(), 1);
    assert_eq!(new_pod.recorded()[0].target, target);
    assert_eq!(directory.reads(), 2, "startup plus one target_pod refresh");
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cold_stop_workers_member_provision_and_freeze_contracts() {
    let pool_a = wake_backend().await;
    let draining = wake_backend().await;
    let pool_b = backend().await;
    // Pick a Space id whose rendezvous winner across all pools would be pool-b.
    let all = vec![
        node_in_pool("pool-a", pool_a.addr(), false),
        node_in_pool("pool-a", draining.addr(), true),
        node_in_pool("pool-b", pool_b.addr(), false),
    ];
    let space = (0..)
        .map(|_| Id::new())
        .find(|id| {
            let text = id.to_string();
            neha_gateway::rendezvous::score(&text, pool_b.addr())
                > neha_gateway::rendezvous::score(&text, pool_a.addr())
                && neha_gateway::rendezvous::score(&text, pool_b.addr())
                    > neha_gateway::rendezvous::score(&text, draining.addr())
        })
        .expect("a Space id exists whose HRW winner is the foreign pool");
    let placement = placement_in_pool("pool-a", space, None);
    let snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement.clone())]),
        nodes: all,
    };
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned(), "pool-b".to_owned()];
    config.trusted_proxies = vec!["127.0.0.1/32".parse().unwrap()];
    let (gateway, directory) = gateway_with_config(config, snapshot).await;

    let stop = format!("/internal/spaces/{space}/stop-workers");
    let (status, _) = post_internal(gateway.addr, &stop).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        pool_a.hits(),
        1,
        "cold cleanup runs on the healthy pool-a Pod"
    );
    assert_eq!(pool_b.hits(), 0, "pool-b must never receive pool-a cleanup");
    assert_eq!(draining.hits(), 0, "draining Pods are not selected");
    assert_eq!(pool_a.recorded()[0].target, stop);

    // With an Owner, stop-workers goes to the Owner instead of rendezvous.
    let owned = placement_in_pool("pool-a", space, Some(pool_a.addr()));
    directory.set(ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), owned.clone())]),
        by_id: HashMap::from([(space, owned)]),
        nodes: vec![
            node_in_pool("pool-a", pool_a.addr(), false),
            node_in_pool("pool-b", pool_b.addr(), false),
        ],
    });
    gateway.refresh().await.unwrap();
    let (status, _) = post_internal(gateway.addr, &stop).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pool_a.hits(), 2);
    assert_eq!(pool_b.hits(), 0);

    // member-provision cold is 503, freeze cold stays 204, and a cold
    // stop-workers with no healthy local Pod is 503 instead of a false 204.
    let cold = placement_in_pool("pool-a", space, None);
    directory.set(ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), cold.clone())]),
        by_id: HashMap::from([(space, cold.clone())]),
        nodes: vec![node_in_pool("pool-b", pool_b.addr(), false)],
    });
    gateway.refresh().await.unwrap();
    let provision = format!("/internal/spaces/{space}/member-provision");
    assert_eq!(
        post_internal(gateway.addr, &provision).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let freeze = format!("/internal/spaces/{space}/freeze");
    assert_eq!(
        post_internal(gateway.addr, &freeze).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        post_internal(gateway.addr, &stop).await.0,
        StatusCode::SERVICE_UNAVAILABLE,
        "a pool with no healthy Pod cannot fake a cold stop-workers success"
    );
    assert_eq!(pool_b.hits(), 0);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_and_unmapped_remote_pools_fail_closed() {
    let local = backend().await;
    let space: Id = SPACE.parse().unwrap();
    let placement = placement_in_pool("pool-b", space, Some(local.addr()));
    let snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement.clone())]),
        nodes: vec![node_in_pool("pool-a", local.addr(), false)],
    };
    let (_refused, dead_addr) = refused_addr();
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned()];
    config.compute_pool_gateways = HashMap::from([(
        "pool-b".to_owned(),
        vec![PoolGatewayUrl::parse(&format!("https://127.0.0.1:{}", dead_addr.port())).unwrap()],
    )]);
    let (gateway, _directory) = gateway_with_config(config, snapshot).await;
    let client = reqwest::Client::new();

    let response = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "space.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        local.hits(),
        0,
        "an unreachable remote pool never falls back to a local Pod"
    );
    gateway.shutdown().await;

    // A Space in a pool that is neither local nor mapped is 503.
    let space_c: Id = Id::new();
    let placement_c = placement_in_pool("pool-c", space_c, Some(local.addr()));
    let snapshot_c = ClusterSnapshot {
        active: HashMap::from([("other".to_owned(), placement_c.clone())]),
        by_id: HashMap::from([(space_c, placement_c)]),
        nodes: vec![node_in_pool("pool-a", local.addr(), false)],
    };
    let mut config = base_config(Vec::new());
    config.local_compute_pools = vec!["pool-a".to_owned()];
    let (gateway, _directory) = gateway_with_config(config, snapshot_c).await;
    let response = reqwest::Client::new()
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", "other.neha.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(local.hits(), 0);
    gateway.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn host_signed_internal_control_crosses_real_gateways_to_the_exact_pod() {
    let owner = backend().await;
    let target = backend().await;
    let space: Id = SPACE.parse().unwrap();
    let target_node = ClusterNode {
        pod_id: Uuid::new_v4(),
        addr: target.addr(),
        draining: false,
        compute_pool: "pool-b".to_owned(),
    };
    let owner_node = ClusterNode {
        pod_id: Uuid::new_v4(),
        addr: owner.addr(),
        draining: false,
        compute_pool: "pool-b".to_owned(),
    };
    let placement = placement_in_pool("pool-b", space, Some(owner.addr()));
    let pool_snapshot = ClusterSnapshot {
        active: HashMap::from([("space".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement)]),
        nodes: vec![owner_node, target_node.clone()],
    };
    let (pool_b, _pool_b_directory) =
        gateway_with_config(pool_gateway_config(SECRET, true), pool_snapshot.clone()).await;
    let (edge_ok, _edge_directory) =
        gateway_with_config(edge_forwarding_to(pool_b.addr), pool_snapshot.clone()).await;
    // Exactly the Host's `signed_internal_post` shape: root internal path,
    // raw target including `?target_pod`, Host header, signature header, JSON.
    let target_path = format!(
        "/internal/spaces/{space}/freeze?target_pod={}",
        target_node.pod_id
    );
    assert_eq!(
        post_host_control(edge_ok.addr, &target_path, INTERNAL_HOST, SECRET).await,
        StatusCode::OK
    );
    assert_eq!(
        owner.hits(),
        0,
        "target_pod must beat the stale lease owner across both real Gateways"
    );
    assert_eq!(target.hits(), 1);
    {
        let requests = target.recorded();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].target, target_path);
        assert_eq!(requests[0].headers.get("host").unwrap(), INTERNAL_HOST);
        assert_eq!(requests[0].body, b"{\"epoch\":7}");
        assert!(requests[0].headers.get("x-neha-pool-forwarded").is_none());
    }

    // Pool Gateway verifies the forwarded signature with its own secret.
    let (wrong_secret, _wrong_directory) = gateway_with_config(
        pool_gateway_config(b"a-different-gateway-secret", true),
        pool_snapshot.clone(),
    )
    .await;
    let (edge_wrong_secret, _edge_directory) =
        gateway_with_config(edge_forwarding_to(wrong_secret.addr), pool_snapshot.clone()).await;
    assert_eq!(
        post_host_control(edge_wrong_secret.addr, &target_path, INTERNAL_HOST, SECRET).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(target.hits(), 1);
    edge_wrong_secret.shutdown().await;
    wrong_secret.shutdown().await;

    // A Pool Gateway only admits internal calls from configured trusted peers.
    let (untrusted_pool, _untrusted_directory) =
        gateway_with_config(pool_gateway_config(SECRET, false), pool_snapshot.clone()).await;
    let (edge_untrusted_pool, _edge_directory) = gateway_with_config(
        edge_forwarding_to(untrusted_pool.addr),
        pool_snapshot.clone(),
    )
    .await;
    assert_eq!(
        post_host_control(
            edge_untrusted_pool.addr,
            &target_path,
            INTERNAL_HOST,
            SECRET
        )
        .await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(target.hits(), 1);
    edge_untrusted_pool.shutdown().await;
    untrusted_pool.shutdown().await;

    // The Edge likewise refuses a Host-signed internal call from an untrusted peer.
    let mut untrusted_edge_config = edge_forwarding_to(pool_b.addr);
    untrusted_edge_config.trusted_proxies = Vec::new();
    let (untrusted_edge, _untrusted_edge_directory) =
        gateway_with_config(untrusted_edge_config, pool_snapshot).await;
    assert_eq!(
        post_host_control(untrusted_edge.addr, &target_path, INTERNAL_HOST, SECRET).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(target.hits(), 1);
    assert_eq!(owner.hits(), 0);
    untrusted_edge.shutdown().await;

    edge_ok.shutdown().await;
    pool_b.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn single_origin_remote_default_shell_never_falls_back_to_the_host_root() {
    let host = backend_with(|_| (StatusCode::OK, "host shell".to_owned())).await;
    let remote = backend_with(|_| (StatusCode::OK, "remote shell".to_owned())).await;
    let space: Id = SPACE.parse().unwrap();
    let placement = placement_in_pool("pool-b", space, None);
    let snapshot = ClusterSnapshot {
        active: HashMap::from([("default".to_owned(), placement.clone())]),
        by_id: HashMap::from([(space, placement)]),
        nodes: Vec::new(),
    };
    let mut edge_config = base_config(vec![host.addr().to_string()]);
    edge_config.single_space_address = Some("default".to_owned());
    edge_config.local_compute_pools = vec!["pool-a".to_owned()];
    edge_config.compute_pool_gateways = HashMap::from([(
        "pool-b".to_owned(),
        vec![PoolGatewayUrl::parse(&format!("http://{}", remote.addr())).unwrap()],
    )]);
    let (edge, _directory) = gateway_with_config(edge_config, snapshot.clone()).await;
    let client = reqwest::Client::new();

    // The browser shell and static assets belong to the remote default Space,
    // so they must cross the pool boundary instead of becoming the Host shell.
    for path in ["/", "/assets/app.js"] {
        let response = client
            .get(format!("http://{}{path}", edge.addr))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.text().await.unwrap(), "remote shell", "{path}");
    }
    {
        let requests = remote.recorded();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].target, "/");
        assert_eq!(requests[1].target, "/assets/app.js");
        assert!(
            requests
                .iter()
                .all(|request| request.headers.get("host").unwrap() == DOMAIN)
        );
        assert!(
            requests
                .iter()
                .all(|request| request.headers.get("x-neha-pool-forwarded").is_some())
        );
    }
    assert_eq!(
        host.hits(),
        0,
        "the local Host root must never serve this shell"
    );
    edge.shutdown().await;

    // A real pool-only Pool-B Gateway decides the routed SingleOrigin root
    // request itself; the Edge must pass that answer through instead of
    // turning it into the local Host shell.
    let mut pool_b_config = base_config(Vec::new());
    pool_b_config.local_compute_pools = vec!["pool-b".to_owned()];
    pool_b_config.pool_only = true;
    let (pool_b, _pool_b_directory) = gateway_with_config(pool_b_config, snapshot.clone()).await;
    let mut edge_config = base_config(vec![host.addr().to_string()]);
    edge_config.single_space_address = Some("default".to_owned());
    edge_config.local_compute_pools = vec!["pool-a".to_owned()];
    edge_config.compute_pool_gateways = HashMap::from([(
        "pool-b".to_owned(),
        vec![PoolGatewayUrl::parse(&format!("http://{}", pool_b.addr)).unwrap()],
    )]);
    let (edge, _directory) = gateway_with_config(edge_config, snapshot.clone()).await;
    let response = client
        .get(format!("http://{}/", edge.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "the pool-only remote Gateway owns root-host classification"
    );
    assert_eq!(host.hits(), 0);
    edge.shutdown().await;
    pool_b.shutdown().await;

    // Without a remote pool mapping the shell fails closed instead of falling
    // back to the local Host root.
    let mut edge_config = base_config(vec![host.addr().to_string()]);
    edge_config.single_space_address = Some("default".to_owned());
    edge_config.local_compute_pools = vec!["pool-a".to_owned()];
    let (edge, _directory) = gateway_with_config(edge_config, snapshot).await;
    let response = client
        .get(format!("http://{}/", edge.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(host.hits(), 0);
    edge.shutdown().await;
}
