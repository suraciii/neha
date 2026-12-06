//! The Cluster routing directory and its short-lived in-memory snapshot.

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
}

/// One Space and its current known owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpacePlacement {
    /// The immutable Space identifier.
    pub id: Id,
    /// The owner Pod's address when the lease names an active Pod.
    pub owner: Option<SocketAddr>,
    /// Whether the Space is active and publicly routable.
    pub active: bool,
}

/// One consistent routing directory read.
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

    /// Returns one active Pod by its address.
    #[must_use]
    pub fn node(&self, addr: SocketAddr) -> Option<&ClusterNode> {
        self.nodes.iter().find(|node| node.addr == addr)
    }
}

/// The read-only Cluster directory used by the Gateway.
pub trait ClusterDirectory: Send + Sync {
    /// Reads one consistent membership and placement snapshot.
    fn snapshot(&self) -> BoxFuture<'_, Result<ClusterSnapshot, DirectoryError>>;
}

/// A deterministic directory for tests.
#[cfg(feature = "test-support")]
#[derive(Debug, Default)]
pub struct MemoryDirectory {
    snapshot: std::sync::RwLock<ClusterSnapshot>,
    reads: std::sync::atomic::AtomicUsize,
}

#[cfg(feature = "test-support")]
impl MemoryDirectory {
    /// Replaces the directory observed by the Gateway.
    pub fn set(&self, snapshot: ClusterSnapshot) {
        *self.snapshot.write().expect("directory lock") = snapshot;
    }

    /// Returns the number of directory snapshots read through this fixture.
    #[must_use]
    pub fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(feature = "test-support")]
impl ClusterDirectory for MemoryDirectory {
    fn snapshot(&self) -> BoxFuture<'_, Result<ClusterSnapshot, DirectoryError>> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let snapshot = self.snapshot.read().expect("directory lock").clone();
        Box::pin(async move { Ok(snapshot) })
    }
}
