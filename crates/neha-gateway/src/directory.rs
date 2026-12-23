//! The Cluster routing directory and its test fixture.

use std::collections::HashMap;
use std::net::SocketAddr;

use futures_util::future::BoxFuture;
use neha::id::Id;
use thiserror::Error;
use uuid::Uuid;

/// A routing directory read failed.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct DirectoryError(pub String);

/// One active Pod in the Cluster membership snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClusterNode {
    /// The Pod's stable identifier.
    pub pod_id: Uuid,
    /// The Pod's HTTP `ip:port` authority.
    pub addr: SocketAddr,
    /// Whether the Pod stopped accepting new Spaces.
    pub draining: bool,
    /// The compute pool whose Pod network can reach this Pod.
    pub compute_pool: String,
}

/// One Space and its current known owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpacePlacement {
    /// The immutable Space identifier.
    pub id: Id,
    /// The owner Pod's address when the lease names an active Pod.
    pub owner: Option<SocketAddr>,
    /// The owner Pod's stable identifier when the lease names one.
    ///
    /// Resolved against the live membership snapshot strictly within
    /// `compute_pool` when the lease address is not (yet) routable.
    pub owner_pod: Option<Uuid>,
    /// Whether the Space is active and publicly routable.
    pub active: bool,
    /// The compute pool that owns and runs this Space.
    pub compute_pool: String,
}

/// A complete routing directory fixture.
///
/// The Gateway itself reads membership and Space placement separately; this
/// shape remains the configuration input for `MemoryDirectory` so tests can
/// provide a full routing picture at once.
#[derive(Clone, Debug, Default)]
pub struct ClusterSnapshot {
    /// Publicly routable Spaces keyed by their lowercase subdomain address.
    pub active: HashMap<String, SpacePlacement>,
    /// Every known Space, including disabled and deleted Spaces, keyed by id.
    pub by_id: HashMap<Id, SpacePlacement>,
    /// Active Pods, including draining Pods that still own Spaces.
    pub nodes: Vec<ClusterNode>,
}

impl ClusterSnapshot {
    /// Returns one Space by its subdomain address.
    #[must_use]
    pub fn space(&self, address: &str) -> Option<&SpacePlacement> {
        self.active.get(address)
    }

    /// Returns one Space by its immutable identifier, whether active or not.
    #[must_use]
    pub fn space_by_id(&self, id: Id) -> Option<&SpacePlacement> {
        self.by_id.get(&id)
    }

    /// Returns one active Pod by its compute pool and address.
    #[must_use]
    pub fn node(&self, compute_pool: &str, addr: SocketAddr) -> Option<&ClusterNode> {
        self.nodes
            .iter()
            .find(|node| node.addr == addr && node.compute_pool == compute_pool)
    }
}

/// The read-only Cluster directory used by the Gateway.
pub trait ClusterDirectory: Send + Sync {
    /// Reads the live Cluster membership snapshot.
    ///
    /// This is the small `cluster_nodes` table, refreshed periodically by the
    /// Gateway, and backs the `/readyz` freshness gate. Implementations load
    /// only Pods whose compute pool is one of the Gateway's local pools.
    fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>>;

    /// Looks up one publicly routable Space by its subdomain address.
    ///
    /// Implementations must only return active, non-deleted Spaces and may use
    /// the unique `host_spaces.address` index. Spaces that have an explicit
    /// custom domain are excluded so their built-in subdomain returns 404.
    fn lookup_space_by_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>>;

    /// Looks up one publicly routable Space by its Operator-configured custom
    /// hostname.
    ///
    /// Implementations must only return active, non-deleted Spaces with a
    /// matching lowercase `host_spaces.custom_host`.
    fn lookup_space_by_custom_host<'a>(
        &'a self,
        _host: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(async { Ok(None) })
    }

    /// Looks up one Space by its immutable identifier for internal control.
    ///
    /// Implementations must **not** filter on `deleted_at` or `status`: a
    /// disabled or soft-deleted Space that still has a lease holder must remain
    /// routable for `/internal/spaces/{id}/freeze` and `/stop-workers` so its
    /// owner Pod can drain it.
    fn lookup_space_by_id(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>>;
}

/// A deterministic directory for tests.
#[cfg(feature = "test-support")]
#[derive(Debug, Default)]
pub struct MemoryDirectory {
    snapshot: std::sync::RwLock<ClusterSnapshot>,
    custom_hosts: std::sync::RwLock<HashMap<String, SpacePlacement>>,
    reads: std::sync::atomic::AtomicUsize,
    address_reads: std::sync::atomic::AtomicUsize,
    custom_host_reads: std::sync::atomic::AtomicUsize,
    id_reads: std::sync::atomic::AtomicUsize,
}

#[cfg(feature = "test-support")]
impl MemoryDirectory {
    /// Replaces the directory observed by the Gateway.
    pub fn set(&self, snapshot: ClusterSnapshot) {
        *self.snapshot.write().expect("directory lock") = snapshot;
    }

    /// Registers or clears a custom-host Space mapping in this test fixture.
    pub fn set_custom_host(&self, host: impl Into<String>, placement: Option<SpacePlacement>) {
        let mut hosts = self.custom_hosts.write().expect("custom hosts lock");
        let host = host.into().to_ascii_lowercase();
        match placement {
            Some(placement) => {
                hosts.insert(host, placement);
            }
            None => {
                hosts.remove(&host);
            }
        }
    }

    /// Returns the number of custom-host lookups served by this fixture.
    #[must_use]
    pub fn custom_host_reads(&self) -> usize {
        self.custom_host_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns the number of membership snapshots read through this fixture.
    #[must_use]
    pub fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns the number of address lookups served by this fixture.
    #[must_use]
    pub fn address_reads(&self) -> usize {
        self.address_reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns the number of identifier lookups served by this fixture.
    #[must_use]
    pub fn id_reads(&self) -> usize {
        self.id_reads.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(feature = "test-support")]
impl ClusterDirectory for MemoryDirectory {
    fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let nodes = self.snapshot.read().expect("directory lock").nodes.clone();
        Box::pin(async move { Ok(nodes) })
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        self.address_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let placement = self
            .snapshot
            .read()
            .expect("directory lock")
            .space(address)
            .cloned();
        Box::pin(async move { Ok(placement) })
    }

    fn lookup_space_by_custom_host<'a>(
        &'a self,
        host: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        self.custom_host_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let placement = self
            .custom_hosts
            .read()
            .expect("custom hosts lock")
            .get(host)
            .cloned();
        Box::pin(async move { Ok(placement) })
    }

    fn lookup_space_by_id(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
        self.id_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let placement = self
            .snapshot
            .read()
            .expect("directory lock")
            .space_by_id(id)
            .cloned();
        Box::pin(async move { Ok(placement) })
    }
}
