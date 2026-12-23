//! Directory refresh, Space placement lookup, owner resolution, and upstream
//! selection.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use neha::cluster::GATEWAY_SIGNATURE_HEADER as SIGNATURE_HEADER;
use neha::id::Id;
use neha::routing::RoutingTopology;
use tokio::time::Instant;

use crate::config::{PoolGatewayUrl, trusted_peer};
use crate::directory::{DirectoryError, SpacePlacement};

use super::cache::{
    ABSENT_SPACE_TTL, CachedPlacement, FailedMisdirectedRefresh, MisdirectedRefresh, NodeSnapshot,
    OwnerRefreshState, SPACE_CACHE_TTL, SnapshotCell, placement_resolves_misdirected,
    remember_cached_owner, resolve_placement_owner, snapshot_expired,
};

use super::forward::{MisdirectedReport, OwnedSpaceSelector, SpaceSelector};

use super::http::{POOL_FORWARDED_HEADER, Upstream, raw_target, single_host};

use super::State;

/// The least interval between membership refreshes forced by an unresolved
/// Space owner, such as a cold Space on a newly registered Pod.
pub(super) const OWNER_REFRESH_COOLDOWN: Duration = Duration::from_millis(250);

/// Maximum time a membership read may wait for the routing directory before
/// the refresh fails and releases `refresh_lock`.
const DIRECTORY_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// The least interval between directory reads triggered by `421` answers.
///
/// A Space handover makes every request to the old Pod misdirect; without a
/// floor a `421` storm would hammer the routing database once per request.
pub(super) const MISDIRECTED_REFRESH_COOLDOWN: Duration = Duration::from_millis(250);

/// First wait before a root-upstream connect retry, in milliseconds.
const ROOT_CONNECT_RETRY_BASE_MS: u64 = 15;
/// Jitter added to the root-upstream connect retry, in milliseconds.
const ROOT_CONNECT_RETRY_JITTER_MS: u64 = 35;

impl State {
    pub(super) fn snapshot(&self) -> Result<Arc<NodeSnapshot>, StatusCode> {
        let cell = self.snapshot.read().expect("Gateway snapshot lock");
        if snapshot_expired(cell.fetched_at, Instant::now()) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        Ok(Arc::clone(&cell.snapshot))
    }

    pub(super) fn snapshot_fetched_at(&self) -> Instant {
        self.snapshot
            .read()
            .expect("Gateway snapshot lock")
            .fetched_at
    }

    async fn fetch_nodes(&self) -> Result<Arc<NodeSnapshot>, DirectoryError> {
        let mut nodes =
            tokio::time::timeout(DIRECTORY_READ_TIMEOUT, self.directory.nodes_snapshot())
                .await
                .map_err(|_| DirectoryError("Gateway routing directory timed out".to_owned()))??;
        nodes.retain(|node| self.config.local_compute_pools.contains(&node.compute_pool));
        let snapshot = Arc::new(NodeSnapshot { nodes });
        let fetched_at = Instant::now();
        self.misdirected_cooldown
            .lock()
            .expect("Gateway misdirected cooldown")
            .last_failure = None;
        *self.snapshot.write().expect("Gateway snapshot lock") = SnapshotCell {
            snapshot: Arc::clone(&snapshot),
            fetched_at,
        };
        Ok(snapshot)
    }

    /// Refreshes the live Pod membership without dropping Space placements.
    pub(super) async fn refresh_nodes(&self) -> Result<(), DirectoryError> {
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(());
        }
        let before = self.snapshot_fetched_at();
        let _refresh = self.refresh_lock.lock().await;
        if self.snapshot_fetched_at() > before {
            return Ok(());
        }
        self.fetch_nodes().await.map(|_| ())
    }

    /// Refreshes membership and drops cached placements for a manual refresh.
    pub(super) async fn refresh(&self) -> Result<(), DirectoryError> {
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.refresh_nodes().await?;
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .clear();
        self.negative
            .lock()
            .expect("Gateway negative cache")
            .clear();
        *self
            .owner_refresh
            .lock()
            .expect("Gateway owner refresh state") = OwnerRefreshState::default();
        Ok(())
    }

    fn peek_cached(&self, selector: SpaceSelector<'_>, now: Instant) -> Option<CachedPlacement> {
        let mut cache = self.space_cache.lock().expect("Gateway space cache");
        match selector {
            SpaceSelector::Address(address) => cache.peek_by_address(address, now),
            SpaceSelector::CustomHost(host) => cache.peek_by_custom_host(host, now),
            SpaceSelector::Id(id) => cache.peek_by_id(id, now),
        }
    }

    pub(super) fn cached_space(
        &self,
        selector: SpaceSelector<'_>,
        now: Instant,
    ) -> Option<SpacePlacement> {
        self.peek_cached(selector, now).map(|entry| entry.placement)
    }

    /// Resolves one Space placement from the bounded cache or the directory.
    ///
    /// A fresh lookup bypasses the cache and replaces (or removes) the cached
    /// entry for its key. Address lookups only return active, non-deleted
    /// Spaces; identifier lookups also return disabled and deleted Spaces so
    /// internal control can drain their owners.
    pub(super) async fn lookup_space(
        &self,
        selector: SpaceSelector<'_>,
        fresh: bool,
    ) -> Result<Option<SpacePlacement>, DirectoryError> {
        if !fresh && let Some(placement) = self.cached_space(selector, Instant::now()) {
            return Ok(Some(placement));
        }
        let started_at = Instant::now();
        let result = match selector {
            SpaceSelector::Address(address) => {
                self.directory.lookup_space_by_address(address).await
            }
            SpaceSelector::CustomHost(host) => {
                self.directory.lookup_space_by_custom_host(host).await
            }
            SpaceSelector::Id(id) => self.directory.lookup_space_by_id(id).await,
        };
        let fetched_at = Instant::now();
        {
            let mut cache = self.space_cache.lock().expect("Gateway space cache");
            match selector {
                SpaceSelector::Address(address) => match &result {
                    Ok(Some(placement)) => cache.insert_address(
                        address,
                        placement.clone(),
                        started_at,
                        fetched_at,
                        SPACE_CACHE_TTL,
                    ),
                    Ok(None) => cache.forget_address(address),
                    Err(_) => {}
                },
                SpaceSelector::CustomHost(host) => match &result {
                    Ok(Some(placement)) => cache.insert_custom_host(
                        host,
                        placement.clone(),
                        started_at,
                        fetched_at,
                        SPACE_CACHE_TTL,
                    ),
                    Ok(None) => cache.forget_custom_host(host),
                    Err(_) => {}
                },
                SpaceSelector::Id(id) => match &result {
                    Ok(Some(placement)) => {
                        cache.insert_id(placement.clone(), started_at, fetched_at, SPACE_CACHE_TTL)
                    }
                    Ok(None) => cache.forget_id(id),
                    Err(_) => {}
                },
            }
        }
        if let Ok(Some(placement)) = &result {
            match selector {
                SpaceSelector::Address(address) => {
                    self.negative
                        .lock()
                        .expect("Gateway negative cache")
                        .remove(address);
                }
                SpaceSelector::CustomHost(host) => {
                    self.negative
                        .lock()
                        .expect("Gateway negative cache")
                        .remove(&format!("host:{host}"));
                }
                SpaceSelector::Id(_) => {}
            }
            self.owner_refresh
                .lock()
                .expect("Gateway owner refresh state")
                .clear_absent(selector, placement, fetched_at);
        }
        result
    }

    pub(super) fn invalidate_cached_space(&self, selector: SpaceSelector<'_>, space_id: Id) {
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .invalidate(space_id, selector);
        self.forget_owner(space_id);
    }

    /// Reads the directory after a `421` without letting an unrelated Space,
    /// Pod, or cached placement suppress it.
    ///
    /// All directory reads serialize on `refresh_lock`. A cached placement
    /// whose read started strictly after `misdirected_at`, or that arrived
    /// after `before_snapshot` and already resolves this Space away from
    /// `answered`, is reused without another query. Otherwise the failing
    /// Space's single cache key is evicted, membership is refreshed, and its
    /// placement is read again. A failed read is shared globally for the
    /// cooldown so a failing database is never hammered, while successful
    /// reads are rate-limited per `(space_id, selector, answered)`. An
    /// authoritative `Ok(None)` is returned as [`MisdirectedRefresh::NotFound`].
    /// A shared cooldown that suppresses the read with an empty cache returns
    /// [`MisdirectedRefresh::NotFound`] only when its shared read found the
    /// current Space's selector absent, or [`MisdirectedRefresh::CooldownCacheMiss`]
    /// otherwise so a live Space (or the other selector of the same Space) is
    /// never misreported as missing.
    pub(super) async fn refresh_after_misdirected(
        &self,
        selector: SpaceSelector<'_>,
        space_id: Id,
        report: MisdirectedReport,
    ) -> Result<MisdirectedRefresh, DirectoryError> {
        let MisdirectedReport {
            answered,
            before_snapshot,
            misdirected_at,
            reported_owner,
        } = report;
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            return Ok(self.cached_space(selector, Instant::now()).map_or(
                MisdirectedRefresh::CooldownCacheMiss,
                MisdirectedRefresh::Found,
            ));
        }
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_add(1, Ordering::SeqCst);
        let _refresh = self.refresh_lock.lock().await;
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_sub(1, Ordering::SeqCst);
        let now = Instant::now();
        let cooldown = Duration::from_millis(self.misdirected_cooldown_ms.load(Ordering::SeqCst));
        let key = (space_id, OwnedSpaceSelector::from(selector), answered);

        let cooldown_entry = {
            let mut state = self
                .misdirected_cooldown
                .lock()
                .expect("Gateway misdirected cooldown");
            if let Some(failure) = state.last_failure.as_ref() {
                if now.saturating_duration_since(failure.attempted_at) < cooldown {
                    return Err(DirectoryError(failure.message.clone()));
                }
                state.last_failure = None;
            }
            state
                .per_source
                .get(&key)
                .filter(|entry| now.saturating_duration_since(entry.at) < cooldown)
                .map(|entry| entry.not_found)
        };
        if let Some(not_found) = cooldown_entry {
            if let Some(placement) = self.cached_space(selector, now) {
                return Ok(MisdirectedRefresh::Found(placement));
            }
            return Ok(if not_found {
                MisdirectedRefresh::NotFound
            } else {
                MisdirectedRefresh::CooldownCacheMiss
            });
        }

        if let Some(entry) = self.peek_cached(selector, now) {
            if entry.started_at > misdirected_at {
                return Ok(MisdirectedRefresh::Found(entry.placement));
            }
            if entry.fetched_at > before_snapshot {
                let snapshot = Arc::clone(
                    &self
                        .snapshot
                        .read()
                        .expect("Gateway snapshot lock")
                        .snapshot,
                );
                if placement_resolves_misdirected(
                    &entry.placement,
                    &snapshot,
                    answered,
                    reported_owner,
                ) {
                    return Ok(MisdirectedRefresh::Found(entry.placement));
                }
            }
        }

        self.invalidate_cached_space(selector, space_id);
        let result = async {
            self.fetch_nodes().await?;
            self.lookup_space(selector, true).await
        }
        .await;
        let finished_at = Instant::now();
        let mut state = self
            .misdirected_cooldown
            .lock()
            .expect("Gateway misdirected cooldown");
        match result {
            Ok(Some(placement)) => {
                state.record_success(key, finished_at, cooldown);
                Ok(MisdirectedRefresh::Found(placement))
            }
            Ok(None) => {
                state.record_not_found(key, finished_at, cooldown);
                Ok(MisdirectedRefresh::NotFound)
            }
            Err(error) => {
                state.last_failure = Some(FailedMisdirectedRefresh {
                    attempted_at: finished_at,
                    message: error.0.clone(),
                });
                Err(error)
            }
        }
    }

    /// Refreshes membership and re-reads one placement when its owner cannot be
    /// resolved from the current node snapshot.
    ///
    /// Concurrent callers serialize on `refresh_lock` and share a completion
    /// that happened after they started waiting. The cooldown is measured from
    /// the end of the attempt (success or failure), so a slow directory read
    /// cannot let queued or subsequent requests query again. Requests arriving
    /// inside the cooldown reuse the cached result without a directory read.
    /// When another Space triggered the cooldown and this Space's cached
    /// placement was invalidated or evicted in the meantime, the caller's
    /// already-resolved placement is reused instead of reporting the live
    /// Space as missing. A Space whose latest authoritative read returned
    /// `Ok(None)` is still reported absent so a stale fallback can never
    /// resurrect it.
    pub(super) async fn resolve_unresolved_owner(
        &self,
        selector: SpaceSelector<'_>,
        fallback_placement: Option<&SpacePlacement>,
    ) -> Result<(Arc<NodeSnapshot>, Option<SpacePlacement>), DirectoryError> {
        let expired_snapshot = || DirectoryError("the routing snapshot expired".to_owned());
        #[cfg(feature = "test-support")]
        if self.refresh_paused.load(Ordering::SeqCst) {
            let snapshot = self.snapshot().map_err(|_| expired_snapshot())?;
            return Ok((snapshot, self.cached_space(selector, Instant::now())));
        }
        let requested_at = Instant::now();
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_add(1, Ordering::SeqCst);
        let _refresh = self.refresh_lock.lock().await;
        #[cfg(feature = "test-support")]
        self.refresh_waiters.fetch_sub(1, Ordering::SeqCst);
        let now = Instant::now();
        let cooldown = Duration::from_millis(self.owner_refresh_cooldown_ms.load(Ordering::SeqCst));
        let absent_ttl = self.absent_space_ttl();
        enum Decision {
            Refresh,
            Reuse { absent: bool },
            Fail(String),
        }
        let decision = {
            let mut state = self
                .owner_refresh
                .lock()
                .expect("Gateway owner refresh state");
            let reusable = state.last_completed.is_some_and(|completed| {
                completed >= requested_at || now.saturating_duration_since(completed) < cooldown
            });
            if reusable {
                match state.last_failure.clone() {
                    Some(message) => Decision::Fail(message),
                    None => Decision::Reuse {
                        absent: state.is_absent(selector, fallback_placement, now),
                    },
                }
            } else {
                Decision::Refresh
            }
        };
        match decision {
            Decision::Fail(message) => Err(DirectoryError(message)),
            Decision::Reuse { absent } => {
                let snapshot = self.snapshot().map_err(|_| expired_snapshot())?;
                let placement = if let Some(placement) = self.cached_space(selector, now) {
                    Some(placement)
                } else if absent {
                    None
                } else {
                    fallback_placement.cloned()
                };
                Ok((snapshot, placement))
            }
            Decision::Refresh => {
                let result: Result<(Arc<NodeSnapshot>, Option<SpacePlacement>), DirectoryError> =
                    async {
                        self.fetch_nodes().await?;
                        let placement = self.lookup_space(selector, true).await?;
                        let snapshot = self.snapshot().map_err(|_| expired_snapshot())?;
                        Ok((snapshot, placement))
                    }
                    .await;
                let completed_at = Instant::now();
                let mut state = self
                    .owner_refresh
                    .lock()
                    .expect("Gateway owner refresh state");
                state.last_completed = Some(completed_at);
                state.last_failure = match &result {
                    Ok(_) => None,
                    Err(error) => Some(error.0.clone()),
                };
                match &result {
                    Ok((_, None)) => {
                        state.record_absent(selector, fallback_placement, completed_at, absent_ttl);
                    }
                    Ok((_, Some(placement))) => {
                        state.clear_absent(selector, placement, completed_at);
                    }
                    Err(_) => {}
                }
                drop(state);
                result
            }
        }
    }

    /// How long a confirmed-absent Space stays excluded from stale fallbacks.
    ///
    /// The window always covers the configured owner-refresh cooldown and at
    /// least as long as a cached placement could still be stale.
    fn absent_space_ttl(&self) -> Duration {
        let cooldown = Duration::from_millis(self.owner_refresh_cooldown_ms.load(Ordering::SeqCst));
        cooldown.max(ABSENT_SPACE_TTL)
    }

    /// Drops one Space's cached owner and placement so the next route reads it.
    pub(super) fn forget_owner(&self, space: Id) {
        self.owners
            .lock()
            .expect("Gateway owner cache")
            .remove(&space);
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .forget_id(space);
    }

    /// Drops only the remembered owner for one Space.
    ///
    /// The connection-retry path has just replaced the cached placement from
    /// the directory, so only the separately remembered owner address must be
    /// forgotten while the fresh placement stays cached.
    pub(super) fn forget_remembered_owner(&self, space: Id) {
        self.owners
            .lock()
            .expect("Gateway owner cache")
            .remove(&space);
    }

    /// The first wait before retrying a root upstream whose connect refused.
    pub(super) fn root_connect_retry_delay(&self) -> Duration {
        let configured = self.root_retry_delay_ms.load(Ordering::SeqCst);
        if configured != 0 {
            return Duration::from_millis(configured);
        }
        let jitter = self.root_retry_counter.fetch_add(1, Ordering::Relaxed);
        Duration::from_millis(ROOT_CONNECT_RETRY_BASE_MS + jitter % ROOT_CONNECT_RETRY_JITTER_MS)
    }

    pub(super) fn owner(
        &self,
        placement: &SpacePlacement,
        snapshot: &NodeSnapshot,
    ) -> Option<SocketAddr> {
        if let Some(cached) = self
            .owners
            .lock()
            .expect("Gateway owner cache")
            .get(&placement.id)
            && cached.expires_at > Instant::now()
            && snapshot
                .node(&placement.compute_pool, cached.addr)
                .is_some()
        {
            return Some(cached.addr);
        }
        resolve_placement_owner(placement, snapshot)
    }

    pub(super) fn remember_owner(
        &self,
        placement: &SpacePlacement,
        snapshot: &NodeSnapshot,
        addr: SocketAddr,
    ) {
        let Some(node) = snapshot.node(&placement.compute_pool, addr) else {
            return;
        };
        let pod_id = node.pod_id;
        self.space_cache
            .lock()
            .expect("Gateway space cache")
            .set_owner(placement.id, addr, Some(pod_id));
        let now = Instant::now();
        let expires_at = now + self.config.refresh_interval * 2;
        remember_cached_owner(
            &mut self.owners.lock().expect("Gateway owner cache"),
            placement.id,
            addr,
            expires_at,
            now,
        );
    }

    pub(super) fn topology(&self) -> RoutingTopology<'_> {
        match self.config.single_space_address.as_deref() {
            Some(default_address) => RoutingTopology::SingleOrigin {
                domain: &self.config.domain,
                default_address,
            },
            None => RoutingTopology::Subdomain {
                domain: &self.config.domain,
            },
        }
    }

    pub(super) fn is_local_pool(&self, compute_pool: &str) -> bool {
        self.config
            .local_compute_pools
            .iter()
            .any(|local| local == compute_pool)
    }

    /// Chooses the next remote compute-pool Gateway endpoint, rotating through
    /// the configured list in order.
    pub(super) fn select_pool_gateway(&self, compute_pool: &str) -> Option<PoolGatewayUrl> {
        let urls = self.config.compute_pool_gateways.get(compute_pool)?;
        if urls.is_empty() {
            return None;
        }
        let mut counters = self
            .pool_forward_counters
            .lock()
            .expect("Gateway pool forward counters");
        let index = counters.entry(compute_pool.to_owned()).or_insert(0);
        let selected = urls[*index % urls.len()].clone();
        *index = index.wrapping_add(1);
        Some(selected)
    }

    /// Returns whether an incoming request carries a trusted and validly signed
    /// `X-Neha-Pool-Forwarded: 1` marker.
    ///
    /// Unsigned or untrusted markers are ignored and stripped like any other
    /// client header, so they can never turn a public request into a loop error.
    pub(super) fn trusted_pool_forwarded(&self, request: &Request<Body>, peer: SocketAddr) -> bool {
        if !trusted_peer(&self.config, peer.ip()) {
            return false;
        }
        let mut values = request.headers().get_all(POOL_FORWARDED_HEADER).iter();
        let Some(first) = values.next() else {
            return false;
        };
        if values.next().is_some() || first.as_bytes() != b"1" {
            return false;
        }
        let Ok(host) = single_host(request.headers()) else {
            return false;
        };
        let target = raw_target(request.uri());
        let supplied = request
            .headers()
            .get(SIGNATURE_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        self.signature
            .verify(request.method().as_str(), &target, &host, supplied)
    }

    pub(super) fn select_root(&self) -> Upstream {
        let index = self.root_counter.fetch_add(1, Ordering::Relaxed);
        Upstream::http(self.config.root_upstreams[index % self.config.root_upstreams.len()].clone())
    }
}
