//! Bounded caches for Space placements, remembered owners, absent Spaces, and
//! unknown-host limits.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use tokio::time::Instant;
use uuid::Uuid;

use crate::directory::{ClusterNode, SpacePlacement};
use crate::rendezvous;

use super::forward::{OwnedSpaceSelector, SpaceSelector};

pub(super) const MAX_UNKNOWN_KEYS: usize = 4_096;

pub(super) const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(5);
pub(super) const SPACE_CACHE_TTL: Duration = Duration::from_secs(30);
pub(super) const MAX_SPACE_CACHE_ENTRIES: usize = 65_536;
/// How many oldest cached placements are evicted together when the cache is
/// full, so a steady stream of new keys does not scan for one victim per key.
pub(super) const SPACE_CACHE_EVICT_BATCH: usize = 64;
pub(super) const MAX_REMEMBERED_OWNERS: usize = 65_536;
/// How many oldest remembered owners are evicted together when the table is
/// full, matching [`SpaceCache`]'s batch eviction.
pub(super) const REMEMBERED_OWNERS_EVICT_BATCH: usize = 64;
/// Maximum number of confirmed-absent Space entries remembered across lookup
/// selectors.
pub(super) const MAX_ABSENT_SPACES: usize = 1_024;
/// Minimum time a confirmed-absent Space is excluded from stale fallbacks;
/// extended to the configured owner-refresh cooldown when that is longer.
pub(super) const ABSENT_SPACE_TTL: Duration = Duration::from_secs(30);

pub(super) const SNAPSHOT_GRACE: Duration = Duration::from_secs(15);

pub(super) struct SnapshotCell {
    pub(super) snapshot: Arc<NodeSnapshot>,
    pub(super) fetched_at: Instant,
}

/// The live Pod membership used to resolve Space owners.
pub(super) struct NodeSnapshot {
    pub(super) nodes: Vec<ClusterNode>,
}

impl NodeSnapshot {
    pub(super) fn node(&self, compute_pool: &str, addr: SocketAddr) -> Option<&ClusterNode> {
        self.nodes
            .iter()
            .find(|node| node.addr == addr && node.compute_pool == compute_pool)
    }

    pub(super) fn node_by_pod(&self, compute_pool: &str, pod_id: Uuid) -> Option<&ClusterNode> {
        self.nodes
            .iter()
            .find(|node| node.pod_id == pod_id && node.compute_pool == compute_pool)
    }
}

pub(super) struct CachedOwner {
    pub(super) addr: SocketAddr,
    pub(super) expires_at: Instant,
}

#[derive(Clone)]
pub(super) struct CachedPlacement {
    pub(super) placement: SpacePlacement,
    pub(super) started_at: Instant,
    pub(super) fetched_at: Instant,
    pub(super) expires_at: Instant,
}

impl CachedPlacement {
    #[cfg(any(test, feature = "test-support"))]
    fn age(&mut self, age: Duration) {
        self.started_at -= age;
        self.fetched_at -= age;
        self.expires_at -= age;
    }
}

/// Bounded, short-lived Space placements split by lookup key.
///
/// Public and SingleOrigin traffic looks up by address; internal control looks
/// up by identifier without filtering deleted or disabled Spaces. Both tables
/// expire entries after [`SPACE_CACHE_TTL`], and the cache holds at most
/// [`MAX_SPACE_CACHE_ENTRIES`] entries across both tables. When full it first
/// drops expired entries and then evicts a small batch of the oldest entries
/// by fetch time, so an unbounded stream of addresses can never grow memory
/// without bound and a burst of new keys does not discard every hot entry.
#[derive(Default)]
pub(super) struct SpaceCache {
    pub(super) by_address: HashMap<String, CachedPlacement>,
    pub(super) by_custom_host: HashMap<String, CachedPlacement>,
    pub(super) by_id: HashMap<Id, CachedPlacement>,
    /// Maps an id cached through its address back to that address, so a `421`
    /// can evict exactly one Space from all tables.
    pub(super) addresses: HashMap<Id, String>,
    /// Maps an id cached through its custom host back to that host.
    pub(super) custom_hosts: HashMap<Id, String>,
}

impl SpaceCache {
    pub(super) fn peek_by_address(
        &mut self,
        address: &str,
        now: Instant,
    ) -> Option<CachedPlacement> {
        if self
            .by_address
            .get(address)
            .is_some_and(|entry| entry.expires_at <= now)
        {
            self.remove_address(address);
            return None;
        }
        self.by_address.get(address).cloned()
    }

    pub(super) fn peek_by_custom_host(
        &mut self,
        host: &str,
        now: Instant,
    ) -> Option<CachedPlacement> {
        if self
            .by_custom_host
            .get(host)
            .is_some_and(|entry| entry.expires_at <= now)
        {
            self.remove_custom_host(host);
            return None;
        }
        self.by_custom_host.get(host).cloned()
    }

    pub(super) fn peek_by_id(&mut self, id: Id, now: Instant) -> Option<CachedPlacement> {
        if self
            .by_id
            .get(&id)
            .is_some_and(|entry| entry.expires_at <= now)
        {
            self.by_id.remove(&id);
            return None;
        }
        self.by_id.get(&id).cloned()
    }

    pub(super) fn insert_address(
        &mut self,
        address: &str,
        placement: SpacePlacement,
        started_at: Instant,
        fetched_at: Instant,
        ttl: Duration,
    ) {
        let id = placement.id;
        if let Some(previous) = self.by_address.remove(address) {
            let previous_id = previous.placement.id;
            if previous_id != id
                && self
                    .addresses
                    .get(&previous_id)
                    .is_some_and(|mapped| mapped.as_str() == address)
            {
                self.addresses.remove(&previous_id);
            }
        }
        if let Some(previous) = self.addresses.get(&id).cloned()
            && previous.as_str() != address
        {
            self.by_address.remove(&previous);
        }
        self.ensure_capacity(fetched_at);
        self.by_address.insert(
            address.to_owned(),
            CachedPlacement {
                placement,
                started_at,
                fetched_at,
                expires_at: fetched_at + ttl,
            },
        );
        self.addresses.insert(id, address.to_owned());
    }

    pub(super) fn insert_custom_host(
        &mut self,
        host: &str,
        placement: SpacePlacement,
        started_at: Instant,
        fetched_at: Instant,
        ttl: Duration,
    ) {
        let id = placement.id;
        if let Some(previous) = self.by_custom_host.remove(host) {
            let previous_id = previous.placement.id;
            if previous_id != id
                && self
                    .custom_hosts
                    .get(&previous_id)
                    .is_some_and(|mapped| mapped.as_str() == host)
            {
                self.custom_hosts.remove(&previous_id);
            }
        }
        if let Some(previous) = self.custom_hosts.get(&id).cloned()
            && previous.as_str() != host
        {
            self.by_custom_host.remove(&previous);
        }
        self.ensure_capacity(fetched_at);
        self.by_custom_host.insert(
            host.to_owned(),
            CachedPlacement {
                placement,
                started_at,
                fetched_at,
                expires_at: fetched_at + ttl,
            },
        );
        self.custom_hosts.insert(id, host.to_owned());
    }

    pub(super) fn insert_id(
        &mut self,
        placement: SpacePlacement,
        started_at: Instant,
        fetched_at: Instant,
        ttl: Duration,
    ) {
        let id = placement.id;
        if !self.by_id.contains_key(&id) {
            self.ensure_capacity(fetched_at);
        }
        if let Some(address) = self.addresses.get(&id).cloned() {
            if placement.active {
                if let Some(entry) = self.by_address.get_mut(&address) {
                    entry.placement = placement.clone();
                    entry.started_at = started_at;
                    entry.fetched_at = fetched_at;
                    entry.expires_at = fetched_at + ttl;
                }
            } else {
                self.by_address.remove(&address);
                self.addresses.remove(&id);
            }
        }
        if let Some(host) = self.custom_hosts.get(&id).cloned() {
            if placement.active {
                if let Some(entry) = self.by_custom_host.get_mut(&host) {
                    entry.placement = placement.clone();
                    entry.started_at = started_at;
                    entry.fetched_at = fetched_at;
                    entry.expires_at = fetched_at + ttl;
                }
            } else {
                self.by_custom_host.remove(&host);
                self.custom_hosts.remove(&id);
            }
        }
        self.by_id.insert(
            id,
            CachedPlacement {
                placement,
                started_at,
                fetched_at,
                expires_at: fetched_at + ttl,
            },
        );
    }

    pub(super) fn set_owner(&mut self, id: Id, owner: SocketAddr, owner_pod: Option<Uuid>) {
        if let Some(entry) = self.by_id.get_mut(&id) {
            entry.placement.owner = Some(owner);
            entry.placement.owner_pod = owner_pod;
        }
        if let Some(address) = self.addresses.get(&id).cloned()
            && let Some(entry) = self.by_address.get_mut(&address)
        {
            entry.placement.owner = Some(owner);
            entry.placement.owner_pod = owner_pod;
        }
        if let Some(host) = self.custom_hosts.get(&id).cloned()
            && let Some(entry) = self.by_custom_host.get_mut(&host)
        {
            entry.placement.owner = Some(owner);
            entry.placement.owner_pod = owner_pod;
        }
    }

    /// Drops one Space from all lookup tables without touching other Spaces.
    pub(super) fn invalidate(&mut self, id: Id, selector: SpaceSelector<'_>) {
        match selector {
            SpaceSelector::Address(address) => {
                if let Some(entry) = self.by_address.remove(address) {
                    let entry_id = entry.placement.id;
                    self.addresses.remove(&entry_id);
                    self.by_id.remove(&entry_id);
                }
            }
            SpaceSelector::CustomHost(host) => {
                if let Some(entry) = self.by_custom_host.remove(host) {
                    let entry_id = entry.placement.id;
                    self.custom_hosts.remove(&entry_id);
                    self.by_id.remove(&entry_id);
                }
            }
            SpaceSelector::Id(_) => {}
        }
        self.forget_id(id);
    }

    /// Drops an address lookup result that no longer resolves to an active Space.
    pub(super) fn forget_address(&mut self, address: &str) {
        let id = self
            .by_address
            .remove(address)
            .map(|entry| entry.placement.id)
            .or_else(|| {
                self.addresses
                    .iter()
                    .find_map(|(id, mapped)| (mapped.as_str() == address).then_some(*id))
            });
        let Some(id) = id else {
            return;
        };
        if self
            .addresses
            .get(&id)
            .is_some_and(|mapped| mapped.as_str() == address)
        {
            self.addresses.remove(&id);
        }
        self.by_id.remove(&id);
    }

    /// Drops a custom-host lookup result that no longer resolves to an active Space.
    pub(super) fn forget_custom_host(&mut self, host: &str) {
        let id = self
            .by_custom_host
            .remove(host)
            .map(|entry| entry.placement.id)
            .or_else(|| {
                self.custom_hosts
                    .iter()
                    .find_map(|(id, mapped)| (mapped.as_str() == host).then_some(*id))
            });
        let Some(id) = id else {
            return;
        };
        if self
            .custom_hosts
            .get(&id)
            .is_some_and(|mapped| mapped.as_str() == host)
        {
            self.custom_hosts.remove(&id);
        }
        self.by_id.remove(&id);
    }

    pub(super) fn forget_id(&mut self, id: Id) {
        self.by_id.remove(&id);
        if let Some(address) = self.addresses.remove(&id) {
            self.by_address.remove(&address);
        }
        if let Some(host) = self.custom_hosts.remove(&id) {
            self.by_custom_host.remove(&host);
        }
    }

    pub(super) fn clear(&mut self) {
        self.by_address.clear();
        self.by_custom_host.clear();
        self.by_id.clear();
        self.addresses.clear();
        self.custom_hosts.clear();
    }

    fn ensure_capacity(&mut self, now: Instant) {
        if self.by_address.len() + self.by_custom_host.len() + self.by_id.len()
            < MAX_SPACE_CACHE_ENTRIES
        {
            return;
        }
        self.prune_expired(now);
        if self.by_address.len() + self.by_custom_host.len() + self.by_id.len()
            >= MAX_SPACE_CACHE_ENTRIES
        {
            self.evict_oldest(SPACE_CACHE_EVICT_BATCH);
        }
    }

    pub(super) fn prune_expired(&mut self, now: Instant) {
        self.by_address.retain(|_, entry| entry.expires_at > now);
        self.by_custom_host
            .retain(|_, entry| entry.expires_at > now);
        self.by_id.retain(|_, entry| entry.expires_at > now);
        let by_address = &self.by_address;
        self.addresses
            .retain(|_, address| by_address.contains_key(address));
        let by_custom_host = &self.by_custom_host;
        self.custom_hosts
            .retain(|_, host| by_custom_host.contains_key(host));
    }

    fn evict_oldest(&mut self, limit: usize) {
        enum EntryKey {
            Address(String),
            CustomHost(String),
            Id(Id),
        }
        let mut candidates: Vec<(Instant, EntryKey)> = Vec::with_capacity(
            self.by_address.len() + self.by_custom_host.len() + self.by_id.len(),
        );
        for (address, entry) in &self.by_address {
            candidates.push((entry.fetched_at, EntryKey::Address(address.clone())));
        }
        for (host, entry) in &self.by_custom_host {
            candidates.push((entry.fetched_at, EntryKey::CustomHost(host.clone())));
        }
        for (id, entry) in &self.by_id {
            candidates.push((entry.fetched_at, EntryKey::Id(*id)));
        }
        let evict = limit.min(candidates.len());
        if evict == 0 {
            return;
        }
        if evict < candidates.len() {
            candidates.select_nth_unstable_by_key(evict, |entry| entry.0);
        }
        for (_, key) in candidates.into_iter().take(evict) {
            match key {
                EntryKey::Address(address) => self.remove_address(&address),
                EntryKey::CustomHost(host) => self.remove_custom_host(&host),
                EntryKey::Id(id) => {
                    self.by_id.remove(&id);
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn age(&mut self, age: Duration) {
        for entry in self.by_address.values_mut() {
            entry.age(age);
        }
        for entry in self.by_custom_host.values_mut() {
            entry.age(age);
        }
        for entry in self.by_id.values_mut() {
            entry.age(age);
        }
    }

    fn remove_address(&mut self, address: &str) {
        if let Some(entry) = self.by_address.remove(address) {
            let id = entry.placement.id;
            if self
                .addresses
                .get(&id)
                .is_some_and(|mapped| mapped.as_str() == address)
            {
                self.addresses.remove(&id);
            }
        }
    }

    fn remove_custom_host(&mut self, host: &str) {
        if let Some(entry) = self.by_custom_host.remove(host) {
            let id = entry.placement.id;
            if self
                .custom_hosts
                .get(&id)
                .is_some_and(|mapped| mapped.as_str() == host)
            {
                self.custom_hosts.remove(&id);
            }
        }
    }
}

/// Cooldown state for `421`-triggered directory reads.
///
/// Failed reads share a global cooldown so a failing database is never hammered
/// during a rollout or outage. Successful reads are keyed by
/// `(space_id, selector, pod)` so a handover on one Space or Pod never
/// suppresses the refresh for another Space or Pod draining inside the same
/// window (for example under `maxSurge: 100%`), while a `421` storm against the
/// same Space selector on the same stale Pod shares one read. Address and id
/// lookups are separate keys because an absent active address only means the
/// queried address is not currently routable (the Space may be disabled or
/// soft-deleted), whereas an absent id means the Space row is gone. The
/// `space_id` component keeps a reused address from inheriting an old Space's
/// cooldown. Each entry also remembers whether the shared read found its
/// queried selector absent so a cooldown cache miss reports `NotFound` only for
/// the same Space and selector that was actually queried.
#[derive(Default)]
pub(super) struct MisdirectedCooldown {
    pub(super) last_failure: Option<FailedMisdirectedRefresh>,
    pub(super) per_source: HashMap<(Id, OwnedSpaceSelector, SocketAddr), MisdirectedCooldownEntry>,
}

pub(super) struct MisdirectedCooldownEntry {
    pub(super) at: Instant,
    /// Whether the shared read found its queried selector absent.
    pub(super) not_found: bool,
}

pub(super) struct FailedMisdirectedRefresh {
    pub(super) attempted_at: Instant,
    pub(super) message: String,
}

/// A queried selector an authoritative directory read found absent.
///
/// An address-keyed record means only that the public address is not currently
/// routable (disabled or soft-deleted included); it never implies the Space row
/// itself is gone.
pub(super) struct AbsentSpace {
    expires_at: Instant,
    /// The Space id behind an address-keyed absence, when known.
    space_id: Option<Id>,
}

/// Single-flight state for membership refreshes forced by an unresolved owner.
///
/// `last_completed` is recorded after the attempt finishes (success or
/// failure), so a slow directory read cannot outrun the cooldown and let
/// queued or subsequent requests query again. Requests that were already
/// waiting for `refresh_lock` reuse a completion that happened after they
/// arrived.
///
/// Absence is one-way: a missing id proves the Space row does not exist (and
/// so its public address is absent too), while a missing active address may
/// merely be a disabled or soft-deleted Space whose owner must still be
/// reachable for internal control. Records are therefore keyed by the
/// selector actually queried, and one Space's refresh never forgets another
/// Space's confirmed absence.
#[derive(Default)]
pub(super) struct OwnerRefreshState {
    pub(super) last_completed: Option<Instant>,
    pub(super) last_failure: Option<String>,
    pub(super) absent: HashMap<OwnedSpaceSelector, AbsentSpace>,
}

impl OwnerRefreshState {
    fn prune_absent(&mut self, now: Instant) {
        self.absent.retain(|_, entry| entry.expires_at > now);
    }

    fn insert_absent(
        &mut self,
        key: OwnedSpaceSelector,
        space_id: Option<Id>,
        expires_at: Instant,
        now: Instant,
    ) {
        if !self.absent.contains_key(&key) && self.absent.len() >= MAX_ABSENT_SPACES {
            self.prune_absent(now);
            if self.absent.len() >= MAX_ABSENT_SPACES
                && let Some(oldest) = self
                    .absent
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(key, _)| key.clone())
            {
                self.absent.remove(&oldest);
            }
        }
        self.absent.insert(
            key,
            AbsentSpace {
                expires_at,
                space_id,
            },
        );
    }

    /// Remembers an authoritatively absent queried selector.
    ///
    /// Only the queried selector is recorded. An address-keyed absence keeps
    /// the known Space id so a later active placement can clear it, but never
    /// creates an id alias that would block internal control.
    pub(super) fn record_absent(
        &mut self,
        selector: SpaceSelector<'_>,
        fallback: Option<&SpacePlacement>,
        now: Instant,
        ttl: Duration,
    ) {
        self.prune_absent(now);
        let expires_at = now + ttl;
        let space_id = match selector {
            SpaceSelector::Id(id) => Some(id),
            SpaceSelector::Address(_) | SpaceSelector::CustomHost(_) => {
                fallback.map(|placement| placement.id)
            }
        };
        self.insert_absent(
            OwnedSpaceSelector::from(selector),
            space_id,
            expires_at,
            now,
        );
    }

    /// Clears absence records for a Space a refresh found.
    ///
    /// An active placement clears the current selector, its id record, and
    /// every address record carrying that Space id. An inactive placement
    /// clears only the id record: an id lookup may return a disabled or
    /// soft-deleted Space, and it must never make that Space publicly
    /// routable again.
    pub(super) fn clear_absent(
        &mut self,
        selector: SpaceSelector<'_>,
        placement: &SpacePlacement,
        now: Instant,
    ) {
        self.prune_absent(now);
        let id_key = OwnedSpaceSelector::Id(placement.id);
        if !placement.active {
            self.absent.remove(&id_key);
            return;
        }
        let selector_key = OwnedSpaceSelector::from(selector);
        self.absent.retain(|key, entry| {
            *key != selector_key && *key != id_key && entry.space_id != Some(placement.id)
        });
    }

    /// Returns whether the current selector names a recently confirmed-absent
    /// Space.
    ///
    /// An id lookup trusts only an id-keyed absence. An address lookup trusts
    /// its own address record or, when the fallback placement names the Space
    /// id, an id-keyed absence: a missing Space row necessarily lacks its
    /// public address too.
    pub(super) fn is_absent(
        &mut self,
        selector: SpaceSelector<'_>,
        fallback: Option<&SpacePlacement>,
        now: Instant,
    ) -> bool {
        self.prune_absent(now);
        match selector {
            SpaceSelector::Id(id) => self.absent.contains_key(&OwnedSpaceSelector::Id(id)),
            SpaceSelector::Address(address) => {
                self.absent
                    .contains_key(&OwnedSpaceSelector::Address(address.to_owned()))
                    || fallback.is_some_and(|placement| {
                        self.absent
                            .contains_key(&OwnedSpaceSelector::Id(placement.id))
                    })
            }
            SpaceSelector::CustomHost(host) => {
                self.absent
                    .contains_key(&OwnedSpaceSelector::CustomHost(host.to_owned()))
                    || fallback.is_some_and(|placement| {
                        self.absent
                            .contains_key(&OwnedSpaceSelector::Id(placement.id))
                    })
            }
        }
    }
}

/// How a `421`-triggered placement refresh resolved.
pub(super) enum MisdirectedRefresh {
    /// The directory (or a fresher cached read) names the current placement.
    Found(SpacePlacement),
    /// An authoritative directory read (or its selector-scoped cooldown)
    /// confirmed the queried selector absent. For an address lookup this may
    /// only mean the Space is disabled or soft-deleted; it never implies the
    /// Space row is gone, and the record applies only to the same selector.
    NotFound,
    /// A shared cooldown suppressed the read and the placement cache was empty;
    /// the already-known placement must still be used to retry.
    CooldownCacheMiss,
}

impl MisdirectedCooldown {
    fn record(
        &mut self,
        key: (Id, OwnedSpaceSelector, SocketAddr),
        now: Instant,
        cooldown: Duration,
        not_found: bool,
    ) {
        self.last_failure = None;
        self.per_source
            .retain(|_, entry| now.saturating_duration_since(entry.at) < cooldown);
        if cooldown.is_zero() {
            return;
        }
        if !self.per_source.contains_key(&key)
            && self.per_source.len() >= MAX_UNKNOWN_KEYS
            && let Some(oldest) = self
                .per_source
                .iter()
                .min_by_key(|(_, entry)| entry.at)
                .map(|(key, _)| key.clone())
        {
            self.per_source.remove(&oldest);
        }
        self.per_source
            .insert(key, MisdirectedCooldownEntry { at: now, not_found });
    }

    pub(super) fn record_success(
        &mut self,
        key: (Id, OwnedSpaceSelector, SocketAddr),
        now: Instant,
        cooldown: Duration,
    ) {
        self.record(key, now, cooldown, false);
    }

    pub(super) fn record_not_found(
        &mut self,
        key: (Id, OwnedSpaceSelector, SocketAddr),
        now: Instant,
        cooldown: Duration,
    ) {
        self.record(key, now, cooldown, true);
    }
}

pub(super) fn snapshot_expired(fetched_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(fetched_at) > SNAPSHOT_GRACE
}

pub(super) fn placement_resolves_misdirected(
    placement: &SpacePlacement,
    snapshot: &NodeSnapshot,
    answered: SocketAddr,
    reported_owner: Option<SocketAddr>,
) -> bool {
    if let Some(reported) = reported_owner
        && reported != answered
        && snapshot.node(&placement.compute_pool, reported).is_none()
    {
        return false;
    }
    if !placement.active {
        return true;
    }
    match resolve_placement_owner(placement, snapshot) {
        Some(owner) if owner != answered => true,
        Some(_) => false,
        None => snapshot
            .node(&placement.compute_pool, answered)
            .is_none_or(|node| node.draining),
    }
}

/// Resolves a Space's Owner Pod from the live membership snapshot.
///
/// The lease-provided `owner` address wins when it names a live Pod in the
/// Space's compute pool. Otherwise the lease's `owner_pod` identity is
/// resolved strictly within that same pool, so a newly registered replacement
/// Pod is reached directly instead of falling through to a misdirected wake.
pub(super) fn resolve_placement_owner(
    placement: &SpacePlacement,
    snapshot: &NodeSnapshot,
) -> Option<SocketAddr> {
    if let Some(owner) = placement.owner
        && snapshot.node(&placement.compute_pool, owner).is_some()
    {
        return Some(owner);
    }
    placement.owner_pod.and_then(|pod| {
        snapshot
            .node_by_pod(&placement.compute_pool, pod)
            .map(|node| node.addr)
    })
}

/// Returns whether resolving a Space owner needs a membership refresh.
///
/// A named owner that is missing from the snapshot is a newly registered Pod;
/// a cold Space with no usable Pod to wake is a snapshot that predates Pod
/// registration. A cold Space with usable Pods already in the snapshot keeps
/// its existing wake path without an extra directory read.
pub(super) fn owner_needs_node_refresh(
    placement: &SpacePlacement,
    snapshot: &NodeSnapshot,
) -> bool {
    if let Some(owner) = placement.owner {
        return snapshot.node(&placement.compute_pool, owner).is_none();
    }
    if let Some(pod) = placement.owner_pod {
        return snapshot.node_by_pod(&placement.compute_pool, pod).is_none();
    }
    rendezvous::select(
        &placement.id.to_string(),
        &placement.compute_pool,
        &snapshot.nodes,
    )
    .is_none()
}

/// Inserts one remembered owner, keeping `State.owners` bounded.
///
/// At the capacity limit it first drops expired entries and then evicts the
/// oldest batch by expiry time, matching [`SpaceCache`]'s policy.
pub(super) fn remember_cached_owner(
    owners: &mut HashMap<Id, CachedOwner>,
    id: Id,
    addr: SocketAddr,
    expires_at: Instant,
    now: Instant,
) {
    if !owners.contains_key(&id) && owners.len() >= MAX_REMEMBERED_OWNERS {
        owners.retain(|_, owner| owner.expires_at > now);
        if owners.len() >= MAX_REMEMBERED_OWNERS {
            let mut candidates: Vec<(Instant, Id)> = owners
                .iter()
                .map(|(id, owner)| (owner.expires_at, *id))
                .collect();
            let evict = REMEMBERED_OWNERS_EVICT_BATCH.min(candidates.len());
            if evict < candidates.len() {
                candidates.select_nth_unstable_by_key(evict, |entry| entry.0);
            }
            for (_, id) in candidates.into_iter().take(evict) {
                owners.remove(&id);
            }
        }
    }
    owners.insert(id, CachedOwner { addr, expires_at });
}

/// Selects the highest-scoring live Pod, excluding the Pods already tried.
pub(super) fn rendezvous_excluding(
    space_id: &str,
    compute_pool: &str,
    snapshot: &NodeSnapshot,
    exclude: &[SocketAddr],
) -> Option<SocketAddr> {
    let nodes: Vec<_> = snapshot
        .nodes
        .iter()
        .filter(|node| node.compute_pool == compute_pool && !exclude.contains(&node.addr))
        .cloned()
        .collect();
    rendezvous::select(space_id, compute_pool, &nodes).map(|node| node.addr)
}

#[derive(Default)]
pub(super) struct UnknownLimiter {
    pub(super) windows: HashMap<(String, std::net::IpAddr), UnknownWindow>,
}

pub(super) struct UnknownWindow {
    started_at: Instant,
    count: u32,
}

struct NegativeEntry {
    expires_at: Instant,
}

#[derive(Default)]
pub(super) struct NegativeCache {
    entries: HashMap<String, NegativeEntry>,
}

impl NegativeCache {
    pub(super) fn contains(&mut self, address: &str, now: Instant) -> bool {
        match self.entries.get(address) {
            Some(entry) if entry.expires_at > now => true,
            Some(_) => {
                self.entries.remove(address);
                false
            }
            None => false,
        }
    }

    pub(super) fn insert(&mut self, address: String, now: Instant) {
        self.entries.retain(|_, entry| entry.expires_at > now);
        if !self.entries.contains_key(&address) && self.entries.len() >= MAX_UNKNOWN_KEYS {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at)
                .map(|(address, _)| address.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(
            address,
            NegativeEntry {
                expires_at: now + NEGATIVE_CACHE_TTL,
            },
        );
    }

    pub(super) fn remove(&mut self, address: &str) {
        self.entries.remove(address);
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

impl UnknownLimiter {
    pub(super) fn allow(
        &mut self,
        host: &str,
        peer: std::net::IpAddr,
        limit: u32,
        window: Duration,
    ) -> bool {
        let now = Instant::now();
        self.windows
            .retain(|_, entry| now.duration_since(entry.started_at) < window);
        let key = (host.to_owned(), peer);
        if !self.windows.contains_key(&key) && self.windows.len() >= MAX_UNKNOWN_KEYS {
            let oldest = self
                .windows
                .iter()
                .min_by_key(|(_, entry)| entry.started_at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.windows.remove(&oldest);
            }
        }
        let entry = self.windows.entry(key).or_insert(UnknownWindow {
            started_at: now,
            count: 0,
        });
        if entry.count >= limit {
            return false;
        }
        entry.count += 1;
        true
    }
}
