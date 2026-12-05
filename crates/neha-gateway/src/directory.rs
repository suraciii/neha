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

/// One active Space and its current known owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpacePlacement {
    /// The immutable Space identifier.
    pub id: Id,
    /// The owner Pod's address when the lease names an active Pod.
    pub owner: Option<SocketAddr>,
}

/// One consistent routing directory read.
#[derive(Clone, Debug, Default)]
pub struct ClusterSnapshot {
    /// Active Spaces keyed by their lowercase subdomain address.
    pub spaces: HashMap<String, SpacePlacement>,
    /// Active Pods, including draining Pods that still own Spaces.
    pub nodes: Vec<ClusterNode>,
}

impl ClusterSnapshot {
    /// Returns one Space by its subdomain address.
    #[must_use]
    pub fn space(&self, address: &str) -> Option<&SpacePlacement> {
        self.spaces.get(address)
    }

    /// Returns one Space by its immutable identifier.
    #[must_use]
    pub fn space_by_id(&self, id: Id) -> Option<&SpacePlacement> {
        self.spaces.values().find(|placement| placement.id == id)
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
}

#[cfg(feature = "test-support")]
impl MemoryDirectory {
    /// Replaces the directory observed by the Gateway.
    pub fn set(&self, snapshot: ClusterSnapshot) {
        *self.snapshot.write().expect("directory lock") = snapshot;
    }
}

#[cfg(feature = "test-support")]
impl ClusterDirectory for MemoryDirectory {
    fn snapshot(&self) -> BoxFuture<'_, Result<ClusterSnapshot, DirectoryError>> {
        let snapshot = self.snapshot.read().expect("directory lock").clone();
        Box::pin(async move { Ok(snapshot) })
    }
}
