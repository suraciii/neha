use super::{
    Config, SpaceSelector, State,
    cache::{
        ABSENT_SPACE_TTL, CachedOwner, MAX_ABSENT_SPACES, MAX_REMEMBERED_OWNERS,
        MAX_SPACE_CACHE_ENTRIES, MAX_UNKNOWN_KEYS, NEGATIVE_CACHE_TTL, NegativeCache,
        OwnerRefreshState, REMEMBERED_OWNERS_EVICT_BATCH, SNAPSHOT_GRACE, SPACE_CACHE_EVICT_BATCH,
        SPACE_CACHE_TTL, SpaceCache, UnknownLimiter, remember_cached_owner,
        resolve_placement_owner, snapshot_expired,
    },
    http::{Replay, ReplayBody},
    tunnel::{CopyOutcome, FrameProgress, TunnelActivity, copy_to_client},
};
use crate::directory::{ClusterDirectory, ClusterNode, DirectoryError, SpacePlacement};
use axum::Extension;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{Method, Request};
use futures_util::future::BoxFuture;
use http_body::Body as _;
use http_body_util::BodyExt as _;
use neha::id::Id;
use std::collections::HashMap;
use std::future::poll_fn;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::Poll;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

struct CountingDirectory {
    nodes: Mutex<Vec<ClusterNode>>,
    reads: AtomicUsize,
}

impl ClusterDirectory for CountingDirectory {
    fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let nodes = self.nodes.lock().expect("directory lock").clone();
        Box::pin(async move { Ok(nodes) })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        _address: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(async { Ok(None) })
    }

    fn lookup_space_by_id(
        &self,
        _id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(async { Ok(None) })
    }
}

/// A directory whose Space placements can be updated by a test.
struct PlacementDirectory {
    nodes: Mutex<Vec<ClusterNode>>,
    placements: Mutex<HashMap<String, SpacePlacement>>,
    reads: AtomicUsize,
}

impl ClusterDirectory for PlacementDirectory {
    fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let nodes = self.nodes.lock().expect("directory lock").clone();
        Box::pin(async move { Ok(nodes) })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        let placement = self
            .placements
            .lock()
            .expect("directory lock")
            .get(address)
            .filter(|placement| placement.active)
            .cloned();
        Box::pin(async move { Ok(placement) })
    }

    fn lookup_space_by_id(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
        let placement = self
            .placements
            .lock()
            .expect("directory lock")
            .values()
            .find(|placement| placement.id == id)
            .cloned();
        Box::pin(async move { Ok(placement) })
    }
}

fn placement(id: Id, owner_pod: Option<Uuid>) -> SpacePlacement {
    SpacePlacement {
        id,
        owner: None,
        owner_pod,
        active: true,
        compute_pool: "default".to_owned(),
    }
}

/// A directory that counts every Space address lookup, so a test can prove
/// a request was refused before it could consult the routing directory.
struct LookupCountingDirectory {
    reads: AtomicUsize,
    address_lookups: AtomicUsize,
}

impl ClusterDirectory for LookupCountingDirectory {
    fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Vec::new()) })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        _address: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        self.address_lookups.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    }

    fn lookup_space_by_id(
        &self,
        _id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(async { Ok(None) })
    }
}

fn lookup_counting_directory() -> Arc<LookupCountingDirectory> {
    Arc::new(LookupCountingDirectory {
        reads: AtomicUsize::new(0),
        address_lookups: AtomicUsize::new(0),
    })
}

fn hook_request(path: String, host: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("host", host)
        .body(Body::empty())
        .unwrap()
}

async fn body_string(response: axum::response::Response) -> String {
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn config() -> Config {
    Config {
        domain: "neha.example".to_owned(),
        root_upstreams: Vec::new(),
        single_space_address: None,
        public_pages_origin: None,
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
        secret: b"test-secret".to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        cold_wake_timeout: Duration::from_secs(2),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(1),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 20,
        unknown_rate_window: Duration::from_secs(10),
    }
}

fn test_directory() -> Arc<PlacementDirectory> {
    Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::new()),
        reads: AtomicUsize::new(0),
    })
}

#[tokio::test]
async fn a_malformed_webhook_path_is_a_json_404_before_any_space_lookup() {
    let directory = lookup_counting_directory();
    let mut single_origin = config();
    single_origin.single_space_address = Some("default".to_owned());
    let state = Arc::new(
        State::new(single_origin, directory.clone(), None)
            .await
            .unwrap(),
    );
    let peer = SocketAddr::from(([203, 0, 113, 9], 40000));
    let send = |path: String| async {
        super::handle(
            Extension(Arc::clone(&state)),
            ConnectInfo(peer),
            hook_request(path, "neha.example"),
        )
        .await
    };
    let startup_reads = directory.reads.load(Ordering::SeqCst);

    for path in [
        "/hooks/v1".to_owned(),
        "/hooks/v1/".to_owned(),
        "/hooks/v1/not-an-id".to_owned(),
        "/hooks/v1/01890a5d-ac96-474b-bcce-b302099a8057".to_owned(),
        format!("/hooks/v1/{}/extra", Id::new()),
        format!("/hooks/v1/{}/", Id::new()),
    ] {
        let response = send(path.clone()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            response.headers()[CONTENT_TYPE],
            "application/json",
            "{path}"
        );
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store", "{path}");
        assert_eq!(
            response.headers()["x-content-type-options"],
            "nosniff",
            "{path}"
        );
        assert_eq!(
            body_string(response).await,
            r#"{"error":"not_found"}"#,
            "{path}"
        );
    }
    assert_eq!(
        directory.address_lookups.load(Ordering::SeqCst),
        0,
        "no malformed path reaches the routing directory"
    );
    assert_eq!(directory.reads.load(Ordering::SeqCst), startup_reads);

    // A well-formed delivery is an API request to the default Space: it is
    // looked up there, never treated as a browser shell route for the Host
    // (which would consult the membership snapshot first).
    let response = send(format!("/hooks/v1/{}", Id::new())).await;
    assert_eq!(
        response.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "the SingleOrigin default Space is missing"
    );
    assert_eq!(directory.address_lookups.load(Ordering::SeqCst), 1);
    assert_eq!(
        directory.reads.load(Ordering::SeqCst),
        startup_reads,
        "an API route skips the browser-shell owner check"
    );
}

#[tokio::test]
async fn webhook_deliveries_spend_their_own_per_address_budget_before_routing() {
    let directory = lookup_counting_directory();
    let mut config = config();
    // The unknown-Space budget must not interfere: the Webhook budget is
    // counted on its own.
    config.unknown_rate_limit = 1_000;
    let state = Arc::new(State::new(config, directory.clone(), None).await.unwrap());
    let peer = SocketAddr::from(([203, 0, 113, 9], 40000));
    let send = |path: String, host: &str| {
        let request = hook_request(path, host);
        let state = Arc::clone(&state);
        async move { super::handle(Extension(state), ConnectInfo(peer), request).await }
    };
    let hook = format!("/hooks/v1/{}", Id::new());

    for _ in 0..60 {
        assert_eq!(
            send(hook.clone(), "team.neha.example").await.status(),
            StatusCode::NOT_FOUND,
            "an unknown Space is a plain 404 inside the budget"
        );
    }
    assert_eq!(
        directory.address_lookups.load(Ordering::SeqCst),
        1,
        "the negative cache answers the repeated lookups"
    );

    let limited = send(hook.clone(), "team.neha.example").await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers()[RETRY_AFTER], "60");
    assert_eq!(limited.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(
        body_string(limited).await,
        r#"{"error":"rate_limited","retry_after_seconds":60}"#
    );
    assert_eq!(
        directory.address_lookups.load(Ordering::SeqCst),
        1,
        "a refused delivery never reaches the routing directory"
    );

    // The budget is one per Space host and client address.
    assert_eq!(
        send(hook, "other.neha.example").await.status(),
        StatusCode::NOT_FOUND
    );
    // A malformed path stays the uniform 404 whatever the budget spent.
    let response = send("/hooks/v1/not-an-id".to_owned(), "team.neha.example").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_string(response).await, r#"{"error":"not_found"}"#);
    // A path outside the namespace keeps its own classification.
    assert_eq!(
        send("/hooks/v2/x".to_owned(), "team.neha.example")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(directory.address_lookups.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn graceful_shutdown_stops_the_tasks_without_marking_the_gateway_fatal() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = super::start(config(), listener, test_directory(), None)
        .await
        .unwrap();
    let state = Arc::clone(&running.state);
    running.shutdown().await;
    assert!(!state.internal_fatal.load(Ordering::SeqCst));
    assert_eq!(state.health(false).status(), StatusCode::OK);
    assert_eq!(
        state.health(true).status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "a stopped Gateway stays not-ready"
    );
}

#[tokio::test]
async fn an_unexpected_listener_exit_marks_the_gateway_fatal_and_wakes_wait_fatal() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut running = super::start(config(), listener, test_directory(), None)
        .await
        .unwrap();
    let state = Arc::clone(&running.state);
    // Ending the listener without draining simulates an unexpected exit.
    running.shutdown_tx.send(true).unwrap();
    let reason = tokio::time::timeout(Duration::from_secs(1), running.wait_fatal())
        .await
        .expect("the listener exit must resolve wait_fatal");
    assert_eq!(reason, super::LISTENER_EXIT_REASON);
    assert!(state.internal_fatal.load(Ordering::SeqCst));
    assert_eq!(
        state.health(false).status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(state.health(true).status(), StatusCode::SERVICE_UNAVAILABLE);
    running.shutdown().await;
}

#[test]
fn a_snapshot_remains_usable_through_the_heartbeat_grace_window() {
    let now = Instant::now();
    assert!(!snapshot_expired(now - Duration::from_secs(3), now));
    assert!(snapshot_expired(
        now - SNAPSHOT_GRACE - Duration::from_secs(1),
        now
    ));
}

#[test]
fn unknown_limiter_evicts_the_oldest_window_instead_of_rejecting_new_hosts() {
    let mut limiter = UnknownLimiter::default();
    let peer = "203.0.113.1".parse().unwrap();
    for index in 0..MAX_UNKNOWN_KEYS {
        assert!(limiter.allow(&format!("space-{index}"), peer, 1, Duration::from_secs(10)));
    }
    assert_eq!(limiter.windows.len(), MAX_UNKNOWN_KEYS);
    assert!(limiter.allow("new-space", peer, 1, Duration::from_secs(10)));
    assert_eq!(limiter.windows.len(), MAX_UNKNOWN_KEYS);
}

#[test]
fn negative_cache_is_bounded_expires_and_removes_active_spaces() {
    let now = Instant::now();
    let mut cache = NegativeCache::default();
    for index in 0..MAX_UNKNOWN_KEYS {
        cache.insert(
            format!("space-{index}"),
            now + Duration::from_nanos(index as u64),
        );
    }
    cache.insert(
        "new-space".to_owned(),
        now + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64),
    );
    assert!(!cache.contains(
        "space-0",
        now + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64)
    ));
    assert!(cache.contains(
        "new-space",
        now + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64)
    ));
    assert!(!cache.contains(
        "new-space",
        now + NEGATIVE_CACHE_TTL + Duration::from_nanos(MAX_UNKNOWN_KEYS as u64 + 1),
    ));

    cache.insert("active-space".to_owned(), now);
    cache.remove("active-space");
    assert!(!cache.contains("active-space", now));
    cache.insert("cleared-space".to_owned(), now);
    cache.clear();
    assert!(!cache.contains("cleared-space", now));
}

#[test]
fn space_cache_is_bounded_expires_and_invalidates_only_one_space() {
    let base = Instant::now();
    let later = base + Duration::from_secs(1);
    let mut cache = SpaceCache::default();
    for index in 0..MAX_SPACE_CACHE_ENTRIES {
        let fetched_at = base + Duration::from_nanos(index as u64);
        cache.insert_address(
            &format!("space-{index}"),
            SpacePlacement {
                id: Id::from_deterministic(index as u64, &[]),
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            fetched_at,
            SPACE_CACHE_TTL,
        );
    }
    assert_eq!(cache.by_address.len(), MAX_SPACE_CACHE_ENTRIES);
    assert!(
        cache
            .peek_by_address(&format!("space-{}", MAX_SPACE_CACHE_ENTRIES - 1), base)
            .is_some()
    );
    cache.insert_address(
        "new-space",
        SpacePlacement {
            id: Id::from_deterministic(MAX_SPACE_CACHE_ENTRIES as u64 + 1, &[]),
            owner: None,
            owner_pod: None,
            active: true,
            compute_pool: "default".to_owned(),
        },
        base,
        later,
        SPACE_CACHE_TTL,
    );
    assert_eq!(
        cache.by_address.len() + cache.by_id.len(),
        MAX_SPACE_CACHE_ENTRIES - SPACE_CACHE_EVICT_BATCH + 1
    );
    assert!(cache.peek_by_address("space-0", later).is_none());
    assert!(
        cache
            .peek_by_address(&format!("space-{SPACE_CACHE_EVICT_BATCH}"), later)
            .is_some(),
        "only the oldest batch is evicted"
    );
    assert!(cache.peek_by_address("new-space", later).is_some());
    cache.age(Duration::from_secs(31));
    let expired_at = later + SPACE_CACHE_TTL + Duration::from_millis(1);
    assert!(cache.peek_by_address("new-space", expired_at).is_none());
    cache.prune_expired(expired_at);
    assert!(cache.by_address.is_empty());
    assert!(cache.addresses.is_empty());

    let mut by_id = SpaceCache::default();
    for index in 0..MAX_SPACE_CACHE_ENTRIES {
        let fetched_at = base + Duration::from_nanos(index as u64);
        by_id.insert_id(
            SpacePlacement {
                id: Id::from_deterministic(1_000_000 + index as u64, &[]),
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            base,
            fetched_at,
            SPACE_CACHE_TTL,
        );
    }
    assert_eq!(by_id.by_id.len(), MAX_SPACE_CACHE_ENTRIES);
    let newest = Id::from_deterministic(2_000_000, &[]);
    by_id.insert_id(
        SpacePlacement {
            id: newest,
            owner: None,
            owner_pod: None,
            active: true,
            compute_pool: "default".to_owned(),
        },
        base,
        later,
        SPACE_CACHE_TTL,
    );
    assert_eq!(
        by_id.by_address.len() + by_id.by_id.len(),
        MAX_SPACE_CACHE_ENTRIES - SPACE_CACHE_EVICT_BATCH + 1
    );
    assert!(
        by_id
            .peek_by_id(Id::from_deterministic(1_000_000, &[]), base)
            .is_none()
    );
    assert!(by_id.peek_by_id(newest, base).is_some());

    let mut expired = SpaceCache::default();
    let old = base - Duration::from_secs(60);
    for index in 0..MAX_SPACE_CACHE_ENTRIES {
        expired.insert_address(
            &format!("old-{index}"),
            SpacePlacement {
                id: Id::from_deterministic(4_000_000 + index as u64, &[]),
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
            old,
            old,
            Duration::from_secs(1),
        );
    }
    expired.insert_address(
        "fresh",
        SpacePlacement {
            id: Id::from_deterministic(5_000_000, &[]),
            owner: None,
            owner_pod: None,
            active: true,
            compute_pool: "default".to_owned(),
        },
        base,
        base,
        SPACE_CACHE_TTL,
    );
    assert_eq!(expired.by_address.len(), 1);
    assert!(expired.peek_by_address("fresh", base).is_some());

    let first = Id::from_deterministic(3_000_000, &[]);
    let second = Id::from_deterministic(3_000_001, &[]);
    let mut single = SpaceCache::default();
    single.insert_address(
        "first",
        SpacePlacement {
            id: first,
            owner: None,
            owner_pod: None,
            active: true,
            compute_pool: "default".to_owned(),
        },
        base,
        base,
        SPACE_CACHE_TTL,
    );
    single.insert_address(
        "second",
        SpacePlacement {
            id: second,
            owner: None,
            owner_pod: None,
            active: true,
            compute_pool: "default".to_owned(),
        },
        base,
        base,
        SPACE_CACHE_TTL,
    );
    single.insert_id(
        SpacePlacement {
            id: first,
            owner: None,
            owner_pod: None,
            active: true,
            compute_pool: "default".to_owned(),
        },
        base,
        base,
        SPACE_CACHE_TTL,
    );
    single.invalidate(first, SpaceSelector::Address("first"));
    assert!(single.peek_by_address("first", base).is_none());
    assert!(single.peek_by_id(first, base).is_none());
    assert!(single.peek_by_address("second", base).is_some());
}

#[test]
fn resolve_placement_owner_prefers_a_live_owner_then_the_same_pool_owner_pod() {
    let owner_addr: SocketAddr = "127.0.0.1:7001".parse().unwrap();
    let pod_addr: SocketAddr = "127.0.0.1:7002".parse().unwrap();
    let foreign_addr: SocketAddr = "127.0.0.1:7003".parse().unwrap();
    let pod_id = Uuid::new_v4();
    let snapshot = super::NodeSnapshot {
        nodes: vec![
            ClusterNode {
                pod_id: Uuid::new_v4(),
                addr: owner_addr,
                draining: false,
                compute_pool: "default".to_owned(),
            },
            ClusterNode {
                pod_id,
                addr: pod_addr,
                draining: false,
                compute_pool: "default".to_owned(),
            },
        ],
    };
    let with_owner = |owner, owner_pod| SpacePlacement {
        id: Id::from_deterministic(1, &[]),
        owner,
        owner_pod,
        active: true,
        compute_pool: "default".to_owned(),
    };
    assert_eq!(
        resolve_placement_owner(&with_owner(Some(owner_addr), None), &snapshot),
        Some(owner_addr)
    );
    assert_eq!(
        resolve_placement_owner(&with_owner(None, Some(pod_id)), &snapshot),
        Some(pod_addr)
    );
    assert_eq!(
        resolve_placement_owner(
            &with_owner(Some("127.0.0.1:9".parse().unwrap()), Some(pod_id)),
            &snapshot
        ),
        Some(pod_addr),
        "a stale lease address falls back to the recorded owner_pod"
    );

    let foreign_only = super::NodeSnapshot {
        nodes: vec![ClusterNode {
            pod_id,
            addr: foreign_addr,
            draining: false,
            compute_pool: "other".to_owned(),
        }],
    };
    assert_eq!(
        resolve_placement_owner(&with_owner(None, Some(pod_id)), &foreign_only),
        None,
        "owner_pod is resolved strictly within the Space compute pool"
    );
    assert_eq!(
        resolve_placement_owner(&with_owner(Some(foreign_addr), Some(pod_id)), &foreign_only),
        None
    );
}

#[test]
fn remembered_owners_trim_expired_entries_then_evict_the_oldest_batch() {
    let base = Instant::now() + Duration::from_secs(10);
    let addr: SocketAddr = "127.0.0.1:7001".parse().unwrap();
    let mut expired = HashMap::new();
    for index in 0..MAX_REMEMBERED_OWNERS {
        expired.insert(
            Id::from_deterministic(index as u64, &[]),
            CachedOwner {
                addr,
                expires_at: base,
            },
        );
    }
    let fresh = Id::from_deterministic(MAX_REMEMBERED_OWNERS as u64 + 1, &[]);
    remember_cached_owner(
        &mut expired,
        fresh,
        addr,
        base + Duration::from_secs(30),
        base,
    );
    assert_eq!(
        expired.len(),
        1,
        "expired owners are trimmed before any eviction"
    );
    assert!(expired.contains_key(&fresh));

    let mut full = HashMap::new();
    for index in 0..MAX_REMEMBERED_OWNERS {
        full.insert(
            Id::from_deterministic(index as u64, &[]),
            CachedOwner {
                addr,
                expires_at: base + Duration::from_nanos(index as u64 + 1),
            },
        );
    }
    let newest = Id::from_deterministic(MAX_REMEMBERED_OWNERS as u64 + 1, &[]);
    remember_cached_owner(
        &mut full,
        newest,
        addr,
        base + Duration::from_secs(30),
        base,
    );
    assert_eq!(
        full.len(),
        MAX_REMEMBERED_OWNERS - REMEMBERED_OWNERS_EVICT_BATCH + 1
    );
    for index in 0..REMEMBERED_OWNERS_EVICT_BATCH {
        assert!(
            !full.contains_key(&Id::from_deterministic(index as u64, &[])),
            "owner {index} was among the oldest evicted batch"
        );
    }
    assert!(full.contains_key(&Id::from_deterministic(
        REMEMBERED_OWNERS_EVICT_BATCH as u64,
        &[]
    )));
    assert!(full.contains_key(&newest));
}

#[tokio::test]
async fn remember_owner_updates_both_caches_and_error_paths_clear_owner_pod() {
    let addr: SocketAddr = "127.0.0.1:7001".parse().unwrap();
    let node = ClusterNode {
        pod_id: Uuid::new_v4(),
        addr,
        draining: false,
        compute_pool: "default".to_owned(),
    };
    let directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(vec![node.clone()]),
        placements: Mutex::new(HashMap::new()),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory, None).await.unwrap());
    let space = placement(Id::from_deterministic(7, &[]), None);
    let snapshot = state.snapshot().unwrap();
    let now = Instant::now();
    state.space_cache.lock().unwrap().insert_address(
        "space",
        space.clone(),
        now,
        now,
        SPACE_CACHE_TTL,
    );
    state.remember_owner(&space, &snapshot, addr);
    {
        let owners = state.owners.lock().unwrap();
        let cached = owners.get(&space.id).expect("owner is remembered");
        assert_eq!(cached.addr, addr);
    }
    let cached = state
        .cached_space(SpaceSelector::Address("space"), Instant::now())
        .expect("cached placement");
    assert_eq!(cached.owner, Some(addr));
    assert_eq!(
        cached.owner_pod,
        Some(node.pod_id),
        "remember_owner writes the authoritative Pod id through the single update entry"
    );

    state.invalidate_cached_space(SpaceSelector::Address("space"), space.id);
    assert!(!state.owners.lock().unwrap().contains_key(&space.id));
    assert!(
        state
            .cached_space(SpaceSelector::Address("space"), Instant::now())
            .is_none()
    );

    state.space_cache.lock().unwrap().insert_address(
        "space",
        space.clone(),
        now,
        now,
        SPACE_CACHE_TTL,
    );
    state.remember_owner(&space, &snapshot, addr);
    state.forget_owner(space.id);
    assert!(!state.owners.lock().unwrap().contains_key(&space.id));
    assert!(
        state
            .cached_space(SpaceSelector::Address("space"), Instant::now())
            .is_none()
    );
}

#[tokio::test]
async fn resolve_unresolved_owner_reuses_fallback_placement_but_never_revives_an_absent_space() {
    let live = placement(Id::from_deterministic(10, &[]), None);
    let directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::from([("live".to_owned(), live.clone())])),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
    state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let (_, resolved) = state
        .resolve_unresolved_owner(SpaceSelector::Address("live"), Some(&live))
        .await
        .unwrap();
    assert_eq!(resolved, Some(live.clone()));
    let reads = directory.reads.load(Ordering::SeqCst);
    assert_eq!(reads, 2, "startup plus one owner refresh");

    state.space_cache.lock().unwrap().clear();
    let (_, reused) = state
        .resolve_unresolved_owner(SpaceSelector::Address("live"), Some(&live))
        .await
        .unwrap();
    assert_eq!(
        reused,
        Some(live),
        "a live Space whose cache was invalidated inside another Space's cooldown \
         keeps its already-resolved placement"
    );
    assert_eq!(
        directory.reads.load(Ordering::SeqCst),
        reads,
        "the cooldown still suppresses another directory read"
    );

    let absent_directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::new()),
        reads: AtomicUsize::new(0),
    });
    let absent_state = Arc::new(
        State::new(config(), absent_directory.clone(), None)
            .await
            .unwrap(),
    );
    absent_state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let gone = placement(Id::from_deterministic(11, &[]), None);
    let (_, resolved) = absent_state
        .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
        .await
        .unwrap();
    assert!(
        resolved.is_none(),
        "the directory authoritatively says gone"
    );
    let reads = absent_directory.reads.load(Ordering::SeqCst);
    let (_, reused) = absent_state
        .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
        .await
        .unwrap();
    assert!(
        reused.is_none(),
        "an authoritatively absent Space is never resurrected from the fallback placement"
    );
    assert_eq!(absent_directory.reads.load(Ordering::SeqCst), reads);

    absent_directory
        .placements
        .lock()
        .unwrap()
        .insert("gone".to_owned(), gone.clone());
    absent_state
        .owner_refresh_cooldown_ms
        .store(0, Ordering::SeqCst);
    absent_state.owner_refresh.lock().unwrap().last_completed =
        Some(Instant::now() - Duration::from_secs(1));
    let (_, resolved) = absent_state
        .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
        .await
        .unwrap();
    assert_eq!(
        resolved,
        Some(gone.clone()),
        "a non-absent answer clears the remembered absence"
    );
    absent_state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    absent_state.space_cache.lock().unwrap().clear();
    let (_, reused) = absent_state
        .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
        .await
        .unwrap();
    assert_eq!(reused, Some(gone));
}

#[test]
fn absent_space_records_are_bounded_expire_and_clear_only_the_matching_space() {
    let base = Instant::now();
    let mut state = OwnerRefreshState::default();
    let placement_a = placement(Id::from_deterministic(100, &[]), None);
    let placement_b = placement(Id::from_deterministic(101, &[]), None);

    state.record_absent(
        SpaceSelector::Address("alpha"),
        Some(&placement_a),
        base,
        Duration::from_secs(30),
    );
    assert!(
        state.is_absent(SpaceSelector::Address("alpha"), Some(&placement_a), base),
        "an address-keyed absence is remembered under its address"
    );
    assert!(
        !state.is_absent(SpaceSelector::Id(placement_a.id), None, base),
        "an address-keyed absence must not block internal id control"
    );
    state.record_absent(
        SpaceSelector::Id(placement_b.id),
        Some(&placement_b),
        base,
        Duration::from_secs(30),
    );
    assert!(
        state.is_absent(SpaceSelector::Address("beta"), Some(&placement_b), base),
        "an id-keyed absence also proves the Space's address absent"
    );

    state.clear_absent(SpaceSelector::Address("alpha"), &placement_a, base);
    assert!(!state.is_absent(SpaceSelector::Address("alpha"), Some(&placement_a), base));
    assert!(state.is_absent(SpaceSelector::Id(placement_b.id), Some(&placement_b), base));
    assert!(state.is_absent(SpaceSelector::Address("beta"), Some(&placement_b), base));

    let placement_c = placement(Id::from_deterministic(102, &[]), None);
    state.record_absent(
        SpaceSelector::Address("gamma"),
        Some(&placement_c),
        base,
        Duration::from_secs(30),
    );
    state.clear_absent(SpaceSelector::Id(placement_c.id), &placement_c, base);
    assert!(
        !state.is_absent(SpaceSelector::Address("gamma"), Some(&placement_c), base),
        "an active refresh by id clears the address absence of the same Space"
    );

    let placement_d = placement(Id::from_deterministic(103, &[]), None);
    let disabled_d = SpacePlacement {
        active: false,
        ..placement_d.clone()
    };
    state.record_absent(
        SpaceSelector::Address("delta"),
        Some(&placement_d),
        base,
        Duration::from_secs(30),
    );
    state.record_absent(
        SpaceSelector::Id(placement_d.id),
        Some(&placement_d),
        base,
        Duration::from_secs(30),
    );
    state.clear_absent(SpaceSelector::Id(placement_d.id), &disabled_d, base);
    assert!(
        !state.is_absent(SpaceSelector::Id(placement_d.id), Some(&placement_d), base),
        "an inactive refresh by id clears only the id record"
    );
    assert!(
        state.is_absent(SpaceSelector::Address("delta"), Some(&placement_d), base),
        "an inactive refresh by id must keep the public address absence"
    );

    let later = base + Duration::from_secs(31);
    assert!(!state.is_absent(SpaceSelector::Id(placement_b.id), Some(&placement_b), later));
    assert!(
        state.absent.is_empty(),
        "expired records are pruned on query"
    );

    let mut bounded = OwnerRefreshState::default();
    for index in 0..MAX_ABSENT_SPACES {
        bounded.record_absent(
            SpaceSelector::Address(&format!("space-{index}")),
            None,
            base + Duration::from_nanos(index as u64),
            ABSENT_SPACE_TTL,
        );
    }
    assert_eq!(bounded.absent.len(), MAX_ABSENT_SPACES);
    bounded.record_absent(
        SpaceSelector::Address("space-new"),
        None,
        base + Duration::from_secs(1),
        ABSENT_SPACE_TTL,
    );
    assert!(bounded.absent.len() <= MAX_ABSENT_SPACES);
    assert!(!bounded.is_absent(
        SpaceSelector::Address("space-0"),
        None,
        base + Duration::from_secs(1)
    ));
    assert!(bounded.is_absent(
        SpaceSelector::Address("space-new"),
        None,
        base + Duration::from_secs(1)
    ));

    let mut expired = OwnerRefreshState::default();
    for index in 0..MAX_ABSENT_SPACES {
        expired.record_absent(
            SpaceSelector::Address(&format!("old-{index}")),
            None,
            base + Duration::from_nanos(index as u64),
            Duration::from_secs(1),
        );
    }
    let fresh_at = base + Duration::from_secs(2);
    expired.record_absent(
        SpaceSelector::Address("fresh"),
        None,
        fresh_at,
        ABSENT_SPACE_TTL,
    );
    assert_eq!(expired.absent.len(), 1);
    assert!(expired.is_absent(SpaceSelector::Address("fresh"), None, fresh_at));
}

#[tokio::test]
async fn an_unrelated_refresh_does_not_clear_a_deleted_spaces_absence() {
    let gone = placement(Id::from_deterministic(20, &[]), None);
    let live = placement(Id::from_deterministic(21, &[]), None);
    let directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::from([("live".to_owned(), live.clone())])),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
    state.owner_refresh_cooldown_ms.store(0, Ordering::SeqCst);

    let (_, resolved) = state
        .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
        .await
        .unwrap();
    assert!(resolved.is_none());
    assert_eq!(directory.reads.load(Ordering::SeqCst), 2);

    let guard = state.refresh_lock.lock().await;
    let live_state = Arc::clone(&state);
    let live_for_task = live.clone();
    let live_task = tokio::spawn(async move {
        live_state
            .resolve_unresolved_owner(SpaceSelector::Address("live"), Some(&live_for_task))
            .await
    });
    tokio::task::yield_now().await;
    let gone_state = Arc::clone(&state);
    let gone_for_task = gone.clone();
    let gone_task = tokio::spawn(async move {
        gone_state
            .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone_for_task))
            .await
    });
    tokio::task::yield_now().await;
    drop(guard);

    let (_, live_placement) = live_task.await.unwrap().unwrap();
    assert_eq!(live_placement, Some(live));
    let (_, stale) = gone_task.await.unwrap().unwrap();
    assert!(
        stale.is_none(),
        "an unrelated Ok(Some) refresh must not clear the deleted Space's absence"
    );
    assert_eq!(
        directory.reads.load(Ordering::SeqCst),
        3,
        "the delayed reuse requested before the refresh completed raises no new read"
    );

    state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let (_, by_address) = state
        .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
        .await
        .unwrap();
    assert!(
        by_address.is_none(),
        "an unrelated refresh must not clear the deleted Space's address absence"
    );
    assert_eq!(directory.reads.load(Ordering::SeqCst), 3);
    let (_, by_id) = state
        .resolve_unresolved_owner(SpaceSelector::Id(gone.id), Some(&gone))
        .await
        .unwrap();
    assert_eq!(
        by_id,
        Some(gone),
        "an address-keyed absence must not block internal id control"
    );
    assert_eq!(directory.reads.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn an_id_absence_blocks_an_address_reuse_of_the_same_space() {
    let gone = placement(Id::from_deterministic(30, &[]), None);
    let directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::new()),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
    state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let (_, missing) = state
        .resolve_unresolved_owner(SpaceSelector::Id(gone.id), Some(&gone))
        .await
        .unwrap();
    assert!(missing.is_none());
    let reads = directory.reads.load(Ordering::SeqCst);
    let (_, by_address) = state
        .resolve_unresolved_owner(SpaceSelector::Address("gone"), Some(&gone))
        .await
        .unwrap();
    assert!(
        by_address.is_none(),
        "an absence confirmed by id must block an address reuse of the same Space"
    );
    assert_eq!(
        directory.reads.load(Ordering::SeqCst),
        reads,
        "the address reuse stays inside the owner-refresh cooldown"
    );
}

#[tokio::test]
async fn an_address_absence_never_blocks_an_id_reuse_of_the_same_space() {
    let disabled = SpacePlacement {
        active: false,
        ..placement(Id::from_deterministic(31, &[]), None)
    };
    let public = SpacePlacement {
        active: true,
        ..disabled.clone()
    };
    let directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::from([("disabled".to_owned(), disabled.clone())])),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
    state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let (_, public_lookup) = state
        .resolve_unresolved_owner(SpaceSelector::Address("disabled"), Some(&public))
        .await
        .unwrap();
    assert!(
        public_lookup.is_none(),
        "an address lookup only sees active Spaces"
    );
    let reads = directory.reads.load(Ordering::SeqCst);
    let (_, by_id) = state
        .resolve_unresolved_owner(SpaceSelector::Id(disabled.id), Some(&disabled))
        .await
        .unwrap();
    assert_eq!(
        by_id,
        Some(disabled),
        "an address-keyed absence must not block internal id control for a disabled Space"
    );
    assert_eq!(
        directory.reads.load(Ordering::SeqCst),
        reads,
        "the id control reuses the owner refresh"
    );
}

#[tokio::test]
async fn an_inactive_id_refresh_keeps_the_address_absence_for_public_routing() {
    let id = Id::from_deterministic(32, &[]);
    let disabled = SpacePlacement {
        active: false,
        ..placement(id, None)
    };
    let public = SpacePlacement {
        active: true,
        ..disabled.clone()
    };
    let directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::from([("disabled".to_owned(), disabled.clone())])),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
    state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let (_, public_lookup) = state
        .resolve_unresolved_owner(SpaceSelector::Address("disabled"), Some(&public))
        .await
        .unwrap();
    assert!(public_lookup.is_none());

    state.owner_refresh_cooldown_ms.store(0, Ordering::SeqCst);
    let (_, id_lookup) = state
        .resolve_unresolved_owner(SpaceSelector::Id(id), Some(&public))
        .await
        .unwrap();
    assert_eq!(
        id_lookup,
        Some(disabled),
        "internal id control still finds the disabled Space"
    );
    assert!(
        state.owner_refresh.lock().unwrap().is_absent(
            SpaceSelector::Address("disabled"),
            Some(&public),
            Instant::now()
        ),
        "an inactive id refresh must not clear the public address absence"
    );

    state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let reads = directory.reads.load(Ordering::SeqCst);
    let (_, public_reuse) = state
        .resolve_unresolved_owner(SpaceSelector::Address("disabled"), Some(&public))
        .await
        .unwrap();
    assert!(
        public_reuse.is_none(),
        "an old active public fallback must not revive a disabled Space"
    );
    assert_eq!(directory.reads.load(Ordering::SeqCst), reads);
}

#[tokio::test]
async fn a_reenabled_space_clears_an_absent_public_address() {
    let id = Id::from_deterministic(33, &[]);
    let disabled = SpacePlacement {
        active: false,
        ..placement(id, None)
    };
    let active = placement(id, None);
    let directory = Arc::new(PlacementDirectory {
        nodes: Mutex::new(Vec::new()),
        placements: Mutex::new(HashMap::from([("space".to_owned(), disabled.clone())])),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
    state
        .owner_refresh_cooldown_ms
        .store(300_000, Ordering::SeqCst);
    let (_, missing) = state
        .resolve_unresolved_owner(SpaceSelector::Address("space"), Some(&active))
        .await
        .unwrap();
    assert!(
        missing.is_none(),
        "the disabled Space is not publicly routable"
    );
    assert!(state.owner_refresh.lock().unwrap().is_absent(
        SpaceSelector::Address("space"),
        Some(&active),
        Instant::now()
    ));

    directory
        .placements
        .lock()
        .unwrap()
        .insert("space".to_owned(), active.clone());
    let fetched = state
        .lookup_space(SpaceSelector::Address("space"), false)
        .await
        .unwrap();
    assert_eq!(fetched, Some(active.clone()));
    assert!(
        !state.owner_refresh.lock().unwrap().is_absent(
            SpaceSelector::Address("space"),
            Some(&active),
            Instant::now()
        ),
        "an active lookup_space result clears the remembered absence immediately"
    );

    state.space_cache.lock().unwrap().clear();
    let reads = directory.reads.load(Ordering::SeqCst);
    let (_, reused) = state
        .resolve_unresolved_owner(SpaceSelector::Address("space"), Some(&active))
        .await
        .unwrap();
    assert_eq!(
        reused,
        Some(active),
        "a re-enabled Space must not become 404 inside the cooldown"
    );
    assert_eq!(
        directory.reads.load(Ordering::SeqCst),
        reads,
        "the owner-refresh cooldown is still active"
    );
}

#[tokio::test]
async fn a_refresh_waiter_skips_the_directory_when_the_snapshot_advanced() {
    let directory = Arc::new(CountingDirectory {
        nodes: Mutex::new(Vec::new()),
        reads: AtomicUsize::new(0),
    });
    let state = Arc::new(State::new(config(), directory.clone(), None).await.unwrap());
    let refresh_lock = state.refresh_lock.lock().await;
    let first_state = Arc::clone(&state);
    let first = tokio::spawn(async move { first_state.refresh().await });
    let second_state = Arc::clone(&state);
    let second = tokio::spawn(async move { second_state.refresh().await });
    tokio::task::yield_now().await;
    state.snapshot.write().unwrap().fetched_at = Instant::now() + Duration::from_secs(1);
    drop(refresh_lock);
    assert!(first.await.unwrap().is_ok());
    assert!(second.await.unwrap().is_ok());
    assert_eq!(directory.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_separate_task_can_release_a_pending_replay_body() {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(axum::http::header::EXPECT, "100-continue".parse().unwrap());
    let mut body = Body::from(vec![1_u8, 2, 3]);
    let Replay::Continue(shared) = Replay::new(&headers, &mut body) else {
        panic!("the Expect header selects the replayable body");
    };
    let mut replay = ReplayBody::new(Arc::clone(&shared), Arc::new(AtomicBool::new(false)));
    poll_fn(|cx| {
        assert!(std::pin::Pin::new(&mut replay).poll_frame(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    let gate = Arc::clone(&shared.gate);
    let notifier = tokio::spawn(async move {
        gate.allowed.store(true, Ordering::SeqCst);
        gate.notify.notify_one();
    });
    let frame = tokio::time::timeout(
        Duration::from_secs(1),
        poll_fn(|cx| std::pin::Pin::new(&mut replay).poll_frame(cx)),
    )
    .await
    .expect("the cross-task notification wakes the replay body")
    .unwrap()
    .unwrap();
    assert_eq!(frame.into_data().unwrap().as_ref(), &[1_u8, 2, 3]);
    notifier.await.unwrap();
    assert!(shared.started.load(Ordering::SeqCst));
}

#[tokio::test]
async fn an_abandoned_replay_body_never_starts_the_shared_stream() {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(axum::http::header::EXPECT, "100-continue".parse().unwrap());
    let mut body = Body::from(vec![1_u8, 2, 3]);
    let Replay::Continue(shared) = Replay::new(&headers, &mut body) else {
        panic!("the Expect header selects the replayable body");
    };
    let mut replay = ReplayBody::new(Arc::clone(&shared), Arc::new(AtomicBool::new(true)));
    let frame = poll_fn(|cx| std::pin::Pin::new(&mut replay).poll_frame(cx)).await;
    assert!(frame.is_none());
    assert!(replay.is_end_stream());
    assert!(!shared.started.load(Ordering::SeqCst));
}

#[test]
fn upstream_continue_disables_421_retry_but_a_gateway_open_gate_does_not() {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(axum::http::header::EXPECT, "100-continue".parse().unwrap());
    let mut body = Body::from(vec![1_u8, 2, 3]);
    let Replay::Continue(shared) = Replay::new(&headers, &mut body) else {
        panic!("the Expect header selects the replayable body");
    };

    assert!(shared.can_retry_after_421());
    shared.gate.allowed.store(true, Ordering::SeqCst);
    assert!(
        shared.can_retry_after_421(),
        "the connect-retry path opens the gate without an upstream 100 Continue"
    );
    shared.gate.upstream_continued.store(true, Ordering::SeqCst);
    assert!(!shared.can_retry_after_421());
}

#[test]
fn gateway_signatures_use_the_shared_wire_format() {
    let signer = neha::cluster::GatewaySignature::with_clock(b"gateway secret".to_vec(), 1_000);
    let target = "/internal/spaces/01890a5d-ac96-774b-bcce-b302099a8057/wake?x=1";
    let host = "neha-gateway.neha-system.svc.cluster.local:7337";
    let signed = signer.sign("POST", target, host);
    let (timestamp, signature) = signed.split_once(',').unwrap();
    assert_eq!(timestamp, "t=1000");
    let signature = signature.strip_prefix("v=").unwrap();
    assert_eq!(signature.len(), 64);
    assert!(
        signature
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );

    assert!(signer.verify("POST", target, host, &signed));
    assert!(!signer.verify("GET", target, host, &signed));
    assert!(!signer.verify("POST", "/changed", host, &signed));
    assert!(!signer.verify("POST", target, "other.example", &signed));
    for forged in ["", "t=1000", "t=1000,v=", "t=1000,v=00", "x=1000,v=00"] {
        assert!(
            !signer.verify("POST", target, host, forged),
            "{forged:?} is not a signature"
        );
    }
}

#[test]
fn frame_progress_returns_to_boundary_for_empty_and_extended_frames() {
    // Two-byte empty frames (Pong, Ping, Close, Text, Binary) must return
    // to Boundary immediately, whether delivered whole or 1 byte at a time.
    for (frame, expects_close) in [
        ([0x8A_u8, 0x00], false),
        ([0x89_u8, 0x00], false),
        ([0x88_u8, 0x00], true),
        ([0x81_u8, 0x00], false),
        ([0x82_u8, 0x00], false),
    ] {
        let mut whole = FrameProgress::default();
        whole.advance(&frame);
        assert!(whole.at_boundary(), "{frame:02x?}");
        assert_eq!(whole.bytes_until_boundary(), 0);
        assert_eq!(whole.close_sent(), expects_close);

        let mut split = FrameProgress::default();
        split.advance(&frame[..1]);
        assert!(!split.at_boundary());
        assert_eq!(split.bytes_until_boundary(), 1);
        split.advance(&frame[1..]);
        assert!(split.at_boundary(), "split {frame:02x?}");
        assert_eq!(split.close_sent(), expects_close);
    }

    // 16-bit extended length (126), 64-bit extended length (127), and
    // masked frames must track remaining header/payload bytes accurately
    // across 1-byte chunks.
    let mut frame16 = vec![0x82_u8, 126, 0x00, 0x04];
    frame16.extend_from_slice(b"abcd");
    let mut frame64 = vec![0x81_u8, 127, 0, 0, 0, 0, 0, 0, 0, 3];
    frame64.extend_from_slice(b"xyz");
    let masked_empty = vec![0x8A_u8, 0x80, 1, 2, 3, 4];
    let mut masked16 = vec![0x82_u8, 0x80 | 126, 0x00, 0x02, 9, 8, 7, 6];
    masked16.extend_from_slice(b"hi");
    let close_with_code = vec![0x88_u8, 0x02, 0x03, 0xE8];

    for (frame, expects_close) in [
        (frame16, false),
        (frame64, false),
        (masked_empty, false),
        (masked16, false),
        (close_with_code, true),
    ] {
        let mut progress = FrameProgress::default();
        for (index, byte) in frame.iter().enumerate() {
            progress.advance(std::slice::from_ref(byte));
            let at_end = index + 1 == frame.len();
            assert_eq!(
                progress.at_boundary(),
                at_end,
                "index {index} of {frame:02x?}"
            );
            if !at_end {
                assert!(progress.bytes_until_boundary() >= 1);
            }
        }
        assert_eq!(progress.close_sent(), expects_close);
    }
}

#[tokio::test]
async fn copy_to_client_stops_at_frame_boundary_without_reading_next_frame() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let frame_n = b"\x81\x05hello";
    let frame_next = b"\x81\x05world";

    let (mut backend_tx, mut backend_rx) = tokio::io::duplex(256);
    let (mut client_tx, mut client_rx) = tokio::io::duplex(256);
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let activity = Arc::new(TunnelActivity::new());
    let mut frames = FrameProgress::default();

    // Deliver only the first half of Frame N before shutdown starts.
    backend_tx.write_all(&frame_n[..4]).await.unwrap();

    let copy = tokio::spawn(async move {
        let outcome = copy_to_client(
            &mut backend_rx,
            &mut client_tx,
            &mut frames,
            &mut shutdown_rx,
            Duration::from_secs(10),
            activity,
        )
        .await;
        (outcome, frames, backend_rx)
    });

    let mut first = [0_u8; 4];
    client_rx.read_exact(&mut first).await.unwrap();
    assert_eq!(&first, &frame_n[..4]);

    // Trigger shutdown while mid-frame, then write the rest of Frame N
    // coalesced with all of Frame N+1 in a single write.
    shutdown_tx.send(true).unwrap();
    tokio::task::yield_now().await;
    let mut coalesced = Vec::new();
    coalesced.extend_from_slice(&frame_n[4..]);
    coalesced.extend_from_slice(frame_next);
    backend_tx.write_all(&coalesced).await.unwrap();

    let (outcome, frames, mut remaining_backend) = copy.await.unwrap();
    assert!(matches!(outcome, Ok(CopyOutcome::Close(_))));
    assert!(frames.at_boundary());
    assert!(!frames.close_sent());

    let mut forwarded_rest = Vec::new();
    client_rx.read_to_end(&mut forwarded_rest).await.unwrap();
    assert_eq!(
        forwarded_rest,
        &frame_n[4..],
        "shutdown must forward the rest of Frame N and zero bytes of Frame N+1"
    );

    let mut unread = [0_u8; 7];
    remaining_backend.read_exact(&mut unread).await.unwrap();
    assert_eq!(
        &unread, frame_next,
        "Frame N+1 must remain completely unread on the backend stream"
    );
}

#[tokio::test]
async fn copy_to_client_handles_dropped_shutdown_sender_without_spinning() {
    let (_backend_tx, mut backend_rx) = tokio::io::duplex(64);
    let (mut client_tx, _client_rx) = tokio::io::duplex(64);
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let activity = Arc::new(TunnelActivity::new());
    let mut frames = FrameProgress::default();

    drop(shutdown_tx);
    let outcome = tokio::time::timeout(
        Duration::from_secs(1),
        copy_to_client(
            &mut backend_rx,
            &mut client_tx,
            &mut frames,
            &mut shutdown_rx,
            Duration::from_secs(10),
            activity,
        ),
    )
    .await
    .expect("dropped shutdown sender must exit cleanly")
    .unwrap();
    assert!(matches!(outcome, CopyOutcome::Close(_)));
}

#[tokio::test(start_paused = true)]
async fn copy_to_client_resets_idle_deadline_on_activity_and_times_out_when_idle() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let (mut backend_tx, mut backend_rx) = tokio::io::duplex(256);
    let (mut client_tx, mut client_rx) = tokio::io::duplex(256);
    let (_shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let activity = Arc::new(TunnelActivity::new());
    let mut frames = FrameProgress::default();

    let copy = tokio::spawn(async move {
        copy_to_client(
            &mut backend_rx,
            &mut client_tx,
            &mut frames,
            &mut shutdown_rx,
            Duration::from_secs(10),
            activity,
        )
        .await
    });

    // Advance 6s, then send a frame: the pinned idle timer must reset lazily
    // when the original 10s deadline fires at t=10s instead of timing out.
    tokio::time::advance(Duration::from_secs(6)).await;
    backend_tx.write_all(b"\x81\x02hi").await.unwrap();
    let mut received = [0_u8; 4];
    client_rx.read_exact(&mut received).await.unwrap();
    assert_eq!(&received, b"\x81\x02hi");

    tokio::time::advance(Duration::from_secs(9)).await;
    tokio::task::yield_now().await;
    assert!(
        !copy.is_finished(),
        "activity at t=6s must extend the 10s idle timeout past t=15s"
    );

    // At t=16s (10s after last activity) the tunnel times out cleanly.
    tokio::time::advance(Duration::from_secs(2)).await;
    let error = copy
        .await
        .unwrap()
        .expect_err("10s of inactivity must return TimedOut");
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
}

mod property_tests {
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::time::Duration;

    use neha::id::Id;
    use proptest::prelude::*;
    use tokio::time::Instant;
    use uuid::Uuid;

    use crate::directory::{ClusterNode, SpacePlacement};
    use crate::proxy::cache::{
        FailedMisdirectedRefresh, MAX_ABSENT_SPACES, MAX_SPACE_CACHE_ENTRIES, MAX_UNKNOWN_KEYS,
        MisdirectedCooldown, NEGATIVE_CACHE_TTL, NegativeCache, NodeSnapshot, OwnerRefreshState,
        SpaceCache, placement_resolves_misdirected, resolve_placement_owner,
    };
    use crate::proxy::forward::{OwnedSpaceSelector, SpaceSelector};
    use crate::rendezvous;

    fn pool_strategy() -> impl Strategy<Value = String> {
        prop_oneof![Just("pool-a".to_owned()), Just("pool-b".to_owned())]
    }

    fn node_addr(octet: u8, port: u16) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, octet), port))
    }

    fn fixed_id(index: u8) -> Id {
        Id::from_deterministic(0, &[b"gw-prop-space", &[index]])
    }

    fn fixed_pod(index: u8) -> Uuid {
        Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0000 | u128::from(index))
    }

    fn cluster_node_strategy() -> impl Strategy<Value = ClusterNode> {
        (1u8..20, 7000u16..7010, any::<bool>(), pool_strategy()).prop_map(
            |(octet, port, draining, compute_pool)| ClusterNode {
                pod_id: fixed_pod(octet),
                addr: node_addr(octet, port),
                draining,
                compute_pool,
            },
        )
    }

    fn placement_for(id: Id, active: bool) -> SpacePlacement {
        SpacePlacement {
            id,
            compute_pool: "default".to_owned(),
            active,
            owner: None,
            owner_pod: None,
        }
    }

    #[derive(Clone, Debug)]
    enum CacheOp {
        InsertAddress {
            addr_idx: u8,
            id_idx: u8,
            ttl_secs: u64,
        },
        InsertCustomHost {
            host_idx: u8,
            id_idx: u8,
            ttl_secs: u64,
        },
        InsertId {
            id_idx: u8,
            active: bool,
            ttl_secs: u64,
        },
        SetOwner {
            id_idx: u8,
            octet: u8,
        },
        InvalidateAddress {
            addr_idx: u8,
            id_idx: u8,
        },
        InvalidateCustomHost {
            host_idx: u8,
            id_idx: u8,
        },
        ForgetAddress {
            addr_idx: u8,
        },
        ForgetCustomHost {
            host_idx: u8,
        },
        ForgetId {
            id_idx: u8,
        },
        Prune,
        Advance(u64),
    }

    fn cache_op_strategy() -> impl Strategy<Value = CacheOp> {
        prop_oneof![
            (0u8..4, 0u8..4, 1u64..30).prop_map(|(addr_idx, id_idx, ttl_secs)| {
                CacheOp::InsertAddress {
                    addr_idx,
                    id_idx,
                    ttl_secs,
                }
            }),
            (0u8..4, 0u8..4, 1u64..30).prop_map(|(host_idx, id_idx, ttl_secs)| {
                CacheOp::InsertCustomHost {
                    host_idx,
                    id_idx,
                    ttl_secs,
                }
            }),
            (0u8..4, any::<bool>(), 1u64..30).prop_map(|(id_idx, active, ttl_secs)| {
                CacheOp::InsertId {
                    id_idx,
                    active,
                    ttl_secs,
                }
            }),
            (0u8..4, 1u8..20).prop_map(|(id_idx, octet)| CacheOp::SetOwner { id_idx, octet }),
            (0u8..4, 0u8..4)
                .prop_map(|(addr_idx, id_idx)| CacheOp::InvalidateAddress { addr_idx, id_idx }),
            (0u8..4, 0u8..4)
                .prop_map(|(host_idx, id_idx)| CacheOp::InvalidateCustomHost { host_idx, id_idx }),
            (0u8..4).prop_map(|addr_idx| CacheOp::ForgetAddress { addr_idx }),
            (0u8..4).prop_map(|host_idx| CacheOp::ForgetCustomHost { host_idx }),
            (0u8..4).prop_map(|id_idx| CacheOp::ForgetId { id_idx }),
            Just(CacheOp::Prune),
            (0u64..20).prop_map(CacheOp::Advance),
        ]
    }

    proptest! {
        #[test]
        fn resolve_placement_owner_never_accepts_forged_or_cross_pool_owners(
            nodes in proptest::collection::vec(cluster_node_strategy(), 0..12),
            target_pool in pool_strategy(),
            owner_choice in prop_oneof![
                Just(None),
                (1u8..30, 7000u16..7012).prop_map(|(o, p)| Some(node_addr(o, p))),
            ],
            pod_choice in prop_oneof![
                Just(None),
                (1u8..30).prop_map(|o| Some(fixed_pod(o))),
            ],
        ) {
            let snapshot = NodeSnapshot { nodes };
            let placement = SpacePlacement {
                id: fixed_id(0),
                compute_pool: target_pool.clone(),
                active: true,
                owner: owner_choice,
                owner_pod: pod_choice,
            };

            let resolved = resolve_placement_owner(&placement, &snapshot);

            if let Some(addr) = resolved {
                prop_assert!(
                    snapshot.node(&target_pool, addr).is_some(),
                    "resolved owner {addr} must exist in target compute pool {target_pool}"
                );
            }

            if let Some(owner) = owner_choice
                && snapshot.node(&target_pool, owner).is_some()
            {
                prop_assert_eq!(resolved, Some(owner));
            } else if let Some(pod) = pod_choice
                && let Some(node) = snapshot.node_by_pod(&target_pool, pod)
            {
                prop_assert_eq!(resolved, Some(node.addr));
            } else {
                prop_assert_eq!(resolved, None);
            }
        }

        #[test]
        fn placement_resolves_misdirected_rejects_forged_reported_owners(
            nodes in proptest::collection::vec(cluster_node_strategy(), 0..8),
            target_pool in pool_strategy(),
            answered_octet in 1u8..20,
            forged_octet in 200u8..250,
            active in any::<bool>(),
        ) {
            let snapshot = NodeSnapshot { nodes };
            let answered = node_addr(answered_octet, 7337);
            // Forged address uses an octet outside the cluster node range (1..20),
            // so it can never appear in `snapshot`.
            let forged = node_addr(forged_octet, 7337);
            let placement = SpacePlacement {
                id: fixed_id(1),
                compute_pool: target_pool,
                active,
                owner: None,
                owner_pod: None,
            };

            prop_assert!(!placement_resolves_misdirected(
                &placement,
                &snapshot,
                answered,
                Some(forged),
            ));
        }

        #[test]
        fn space_cache_maintains_index_consistency_and_expiry_invariants(
            ops in proptest::collection::vec(cache_op_strategy(), 1..40),
        ) {
            let mut cache = SpaceCache::default();
            let mut now = Instant::now();
            let addrs = ["a0", "a1", "a2", "a3"];
            let hosts = ["h0.example", "h1.example", "h2.example", "h3.example"];

            for op in ops {
                match op {
                    CacheOp::InsertAddress { addr_idx, id_idx, ttl_secs } => {
                        let id = fixed_id(id_idx);
                        cache.insert_address(
                            addrs[addr_idx as usize],
                            placement_for(id, true),
                            now,
                            now,
                            Duration::from_secs(ttl_secs),
                        );
                    }
                    CacheOp::InsertCustomHost { host_idx, id_idx, ttl_secs } => {
                        let id = fixed_id(id_idx);
                        cache.insert_custom_host(
                            hosts[host_idx as usize],
                            placement_for(id, true),
                            now,
                            now,
                            Duration::from_secs(ttl_secs),
                        );
                    }
                    CacheOp::InsertId { id_idx, active, ttl_secs } => {
                        let id = fixed_id(id_idx);
                        cache.insert_id(
                            placement_for(id, active),
                            now,
                            now,
                            Duration::from_secs(ttl_secs),
                        );
                        if !active {
                            prop_assert!(!cache.addresses.contains_key(&id));
                            prop_assert!(!cache.custom_hosts.contains_key(&id));
                            prop_assert!(cache.by_address.values().all(|e| e.placement.id != id));
                            prop_assert!(cache.by_custom_host.values().all(|e| e.placement.id != id));
                        }
                    }
                    CacheOp::SetOwner { id_idx, octet } => {
                        let id = fixed_id(id_idx);
                        let owner = node_addr(octet, 7337);
                        cache.set_owner(id, owner, Some(fixed_pod(octet)));
                    }
                    CacheOp::InvalidateAddress { addr_idx, id_idx } => {
                        let id = fixed_id(id_idx);
                        let addr = addrs[addr_idx as usize];
                        cache.invalidate(id, SpaceSelector::Address(addr));
                        prop_assert!(!cache.by_address.contains_key(addr));
                        prop_assert!(!cache.by_id.contains_key(&id));
                    }
                    CacheOp::InvalidateCustomHost { host_idx, id_idx } => {
                        let id = fixed_id(id_idx);
                        let host = hosts[host_idx as usize];
                        cache.invalidate(id, SpaceSelector::CustomHost(host));
                        prop_assert!(!cache.by_custom_host.contains_key(host));
                        prop_assert!(!cache.by_id.contains_key(&id));
                    }
                    CacheOp::ForgetAddress { addr_idx } => {
                        cache.forget_address(addrs[addr_idx as usize]);
                    }
                    CacheOp::ForgetCustomHost { host_idx } => {
                        cache.forget_custom_host(hosts[host_idx as usize]);
                    }
                    CacheOp::ForgetId { id_idx } => {
                        let id = fixed_id(id_idx);
                        cache.forget_id(id);
                        prop_assert!(!cache.by_id.contains_key(&id));
                        prop_assert!(!cache.addresses.contains_key(&id));
                        prop_assert!(!cache.custom_hosts.contains_key(&id));
                    }
                    CacheOp::Prune => {
                        cache.prune_expired(now);
                    }
                    CacheOp::Advance(secs) => {
                        now += Duration::from_secs(secs);
                    }
                }

                // Reverse-index consistency: every reverse entry points to an existing
                // forward entry with the same Space id.
                for (id, addr) in &cache.addresses {
                    let forward = cache.by_address.get(addr);
                    prop_assert!(
                        forward.is_some_and(|entry| entry.placement.id == *id),
                        "stale addresses entry for {id} -> {addr}"
                    );
                }
                for (id, host) in &cache.custom_hosts {
                    let forward = cache.by_custom_host.get(host);
                    prop_assert!(
                        forward.is_some_and(|entry| entry.placement.id == *id),
                        "stale custom_hosts entry for {id} -> {host}"
                    );
                }
                prop_assert!(
                    cache.by_address.len() + cache.by_custom_host.len() + cache.by_id.len()
                        <= MAX_SPACE_CACHE_ENTRIES
                );

                // Peek never returns expired placements.
                for addr in addrs {
                    if let Some(entry) = cache.peek_by_address(addr, now) {
                        prop_assert!(entry.expires_at > now);
                    }
                }
                for host in hosts {
                    if let Some(entry) = cache.peek_by_custom_host(host, now) {
                        prop_assert!(entry.expires_at > now);
                    }
                }
                for idx in 0u8..4 {
                    if let Some(entry) = cache.peek_by_id(fixed_id(idx), now) {
                        prop_assert!(entry.expires_at > now);
                    }
                }
            }
        }

        #[test]
        fn owner_refresh_state_enforces_one_way_absence_and_ttl(
            id_idx in 0u8..4,
            ttl_secs in 1u64..120,
            check_offset in 0u64..150,
            use_custom_host in any::<bool>(),
        ) {
            let mut state = OwnerRefreshState::default();
            let now = Instant::now();
            let ttl = Duration::from_secs(ttl_secs);
            let id = fixed_id(id_idx);
            let active = placement_for(id, true);
            let inactive = placement_for(id, false);
            let public_selector = if use_custom_host {
                SpaceSelector::CustomHost("app.example")
            } else {
                SpaceSelector::Address("team")
            };

            // 1. Address/CustomHost absence is one-way: it never marks Id absent.
            state.record_absent(public_selector, Some(&active), now, ttl);
            prop_assert!(state.is_absent(public_selector, Some(&active), now));
            prop_assert!(!state.is_absent(SpaceSelector::Id(id), Some(&active), now));

            // 2. Inactive placement clear only clears Id, never public absence.
            state.clear_absent(SpaceSelector::Id(id), &inactive, now);
            prop_assert!(state.is_absent(public_selector, Some(&active), now));

            // 3. TTL expiry clears absence cleanly.
            let check_at = now + Duration::from_secs(check_offset);
            prop_assert_eq!(
                state.is_absent(public_selector, Some(&active), check_at),
                check_offset < ttl_secs
            );

            // 4. Id absence implies public selector absence via fallback, and an active
            //    placement clears both.
            state.record_absent(SpaceSelector::Id(id), None, now, ttl);
            prop_assert!(state.is_absent(SpaceSelector::Id(id), None, now));
            prop_assert!(state.is_absent(public_selector, Some(&active), now));
            state.clear_absent(public_selector, &active, now);
            prop_assert!(!state.is_absent(SpaceSelector::Id(id), None, now));
            prop_assert!(!state.is_absent(public_selector, Some(&active), now));
            prop_assert!(state.absent.len() <= MAX_ABSENT_SPACES);
        }

        #[test]
        fn misdirected_cooldown_and_negative_cache_respect_bounds_and_expiry(
            cooldown_secs in 0u64..30,
            not_found in any::<bool>(),
            elapsed_secs in 0u64..40,
            neg_elapsed_secs in 0u64..15,
            key_name in "[a-z0-9-]{1,12}",
        ) {
            let now = Instant::now();
            let cooldown = Duration::from_secs(cooldown_secs);
            let key = (
                fixed_id(0),
                OwnedSpaceSelector::Address(key_name.clone()),
                node_addr(1, 7337),
            );
            let other_key = (
                fixed_id(1),
                OwnedSpaceSelector::Id(fixed_id(1)),
                node_addr(2, 7337),
            );

            let mut mc = MisdirectedCooldown {
                last_failure: Some(FailedMisdirectedRefresh {
                    attempted_at: now,
                    message: "boom".to_owned(),
                }),
                ..MisdirectedCooldown::default()
            };
            if not_found {
                mc.record_not_found(key.clone(), now, cooldown);
            } else {
                mc.record_success(key.clone(), now, cooldown);
            }
            prop_assert!(mc.last_failure.is_none());
            if cooldown_secs == 0 {
                prop_assert!(mc.per_source.is_empty());
            } else {
                let entry = mc.per_source.get(&key).expect("recorded entry");
                prop_assert_eq!(entry.not_found, not_found);
                // Recording another key after `elapsed_secs` prunes `key` iff elapsed >= cooldown.
                let later = now + Duration::from_secs(elapsed_secs);
                mc.record_success(other_key, later, cooldown);
                prop_assert_eq!(mc.per_source.contains_key(&key), elapsed_secs < cooldown_secs);
            }
            prop_assert!(mc.per_source.len() <= MAX_UNKNOWN_KEYS);

            let mut neg = NegativeCache::default();
            neg.insert(key_name.clone(), now);
            let probe = now + Duration::from_secs(neg_elapsed_secs);
            prop_assert_eq!(
                neg.contains(&key_name, probe),
                Duration::from_secs(neg_elapsed_secs) < NEGATIVE_CACHE_TTL
            );
            neg.remove(&key_name);
            prop_assert!(!neg.contains(&key_name, now));
        }

        #[test]
        fn rendezvous_select_is_deterministic_pool_isolated_and_monotone(
            space_id in "[a-z0-9-]{1,24}",
            target_pool in pool_strategy(),
            raw_nodes in proptest::collection::vec(cluster_node_strategy(), 0..16),
            rotate_by in 0usize..16,
            extra_node in cluster_node_strategy(),
        ) {
            // Deduplicate by addr so permutation invariance compares distinct endpoints.
            let mut seen = std::collections::HashSet::new();
            let nodes: Vec<ClusterNode> = raw_nodes
                .into_iter()
                .filter(|node| seen.insert(node.addr))
                .collect();

            let winner = rendezvous::select(&space_id, &target_pool, &nodes).cloned();
            let eligible: Vec<&ClusterNode> = nodes
                .iter()
                .filter(|node| !node.draining && node.compute_pool == target_pool)
                .collect();

            if eligible.is_empty() {
                prop_assert!(winner.is_none());
            } else {
                let chosen = winner.as_ref().expect("eligible pool has a winner");
                prop_assert!(!chosen.draining);
                prop_assert_eq!(chosen.compute_pool.as_str(), target_pool.as_str());
                // Permutation invariance: rotating or reversing `nodes` picks the same addr.
                let mut rotated = nodes.clone();
                if !rotated.is_empty() {
                    let k = rotate_by % rotated.len();
                    rotated.rotate_left(k);
                }
                let mut reversed = nodes.clone();
                reversed.reverse();
                prop_assert_eq!(
                    rendezvous::select(&space_id, &target_pool, &rotated).map(|n| n.addr),
                    Some(chosen.addr)
                );
                prop_assert_eq!(
                    rendezvous::select(&space_id, &target_pool, &reversed).map(|n| n.addr),
                    Some(chosen.addr)
                );

                // Monotonicity on removal: dropping non-winning nodes keeps the same winner.
                if nodes.len() > 1 {
                    let without_other: Vec<ClusterNode> = nodes
                        .iter()
                        .filter(|node| {
                            node.addr == chosen.addr
                                || node.draining
                                || node.compute_pool != target_pool
                        })
                        .cloned()
                        .collect();
                    prop_assert_eq!(
                        rendezvous::select(&space_id, &target_pool, &without_other).map(|n| n.addr),
                        Some(chosen.addr)
                    );
                }

                // Monotonicity on addition: adding a fresh node either keeps the winner or picks the new node.
                if !seen.contains(&extra_node.addr) {
                    let mut expanded = nodes;
                    expanded.push(extra_node.clone());
                    let after = rendezvous::select(&space_id, &target_pool, &expanded)
                        .expect("still has eligible nodes");
                    prop_assert!(
                        after.addr == chosen.addr || after.addr == extra_node.addr,
                        "adding {} must keep {} or move to new node, got {}",
                        extra_node.addr,
                        chosen.addr,
                        after.addr
                    );
                }
            }
        }
    }
}
