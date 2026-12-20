//! Space placement seam: makes impossible `(DeploymentMode, Role)` states
//! unrepresentable and replaces scattered `role` / `is_cluster()` / `cluster_node`
//! checks with cohesive capability predicates.

#[cfg(feature = "postgres")]
use std::sync::{Arc, RwLock};

#[cfg(feature = "postgres")]
use neha_record_sql::postgres::cluster::ClusterNode;
#[cfg(feature = "postgres")]
use sqlx::postgres::PgPool;

use neha_host::types::Role;

/// One deployment's replaceable ClusterNode generation.
///
/// A fenced generation can never un-fence itself. Recovery registers a new
/// node under a fresh `pod_id` and swaps it in atomically while every reader
/// takes a cheap snapshot of whichever generation is current.
#[cfg(feature = "postgres")]
pub(crate) struct ClusterNodeSlot {
    node: RwLock<Arc<ClusterNode>>,
    heartbeat_pool: PgPool,
    pod_addr: String,
}

#[cfg(feature = "postgres")]
impl ClusterNodeSlot {
    fn from_node(node: Arc<ClusterNode>) -> Self {
        let heartbeat_pool = node.heartbeat_pool();
        let pod_addr = node.pod_addr().to_owned();
        Self {
            node: RwLock::new(node),
            heartbeat_pool,
            pod_addr,
        }
    }

    fn current(&self) -> Arc<ClusterNode> {
        self.node
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn replace(&self, next: Arc<ClusterNode>) {
        *self
            .node
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
    }

    /// The dedicated heartbeat pool a replacement generation registers with.
    fn heartbeat_pool(&self) -> PgPool {
        self.heartbeat_pool.clone()
    }

    /// The fallback address a replacement generation advertises.
    fn pod_addr(&self) -> &str {
        &self.pod_addr
    }
}

/// Where Spaces execute and which request planes this process serves.
pub(crate) enum SpacePlacement {
    /// Local or Standalone (always `Role::All`): every Space runs in-process;
    /// impossible states like `(Local, Role::Host)` are unrepresentable.
    ///
    /// A Standalone deployment backed by PostgreSQL still carries a shared
    /// `ClusterNode` so its Spaces share one Pod registration and heartbeat
    /// task instead of spawning one per Space.
    InProcess {
        #[cfg(feature = "postgres")]
        node: Option<ClusterNodeSlot>,
    },
    /// Multi-Pod Cluster: PostgreSQL lease ownership + signed `/internal/spaces/*`.
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    Cluster {
        role: Role,
        #[cfg(feature = "postgres")]
        node: Option<ClusterNodeSlot>,
    },
}

impl SpacePlacement {
    /// Local or SQLite-backed Standalone placement: all planes run in-process.
    pub(crate) fn in_process() -> Self {
        Self::InProcess {
            #[cfg(feature = "postgres")]
            node: None,
        }
    }

    /// PostgreSQL-backed Standalone placement: all planes run in-process while
    /// sharing one Pod registration and heartbeat task across Spaces.
    #[cfg(feature = "postgres")]
    pub(crate) fn in_process_with_node(node: Arc<ClusterNode>) -> Self {
        Self::InProcess {
            node: Some(ClusterNodeSlot::from_node(node)),
        }
    }

    /// Multi-Pod Cluster placement for one request-plane role.
    ///
    /// A stateless `Role::Host` Pod never holds a Space lease node.
    #[cfg(feature = "postgres")]
    pub(crate) fn cluster(role: Role, node: Option<Arc<ClusterNode>>) -> Self {
        Self::Cluster {
            role,
            node: if role == Role::Host {
                None
            } else {
                node.map(ClusterNodeSlot::from_node)
            },
        }
    }

    /// Builds a Cluster placement without a live `ClusterNode` for unit tests.
    #[cfg(test)]
    pub(crate) fn cluster_for_test(role: Role) -> Self {
        Self::Cluster {
            role,
            #[cfg(feature = "postgres")]
            node: None,
        }
    }

    /// Builds a Cluster placement with a live `ClusterNode` for unit tests.
    #[cfg(all(test, feature = "postgres"))]
    pub(crate) fn cluster_with_node_for_test(role: Role, node: Arc<ClusterNode>) -> Self {
        Self::Cluster {
            role,
            node: if role == Role::Host {
                None
            } else {
                Some(ClusterNodeSlot::from_node(node))
            },
        }
    }

    /// Whether this deployment runs in multi-Pod Cluster mode.
    pub(crate) fn is_cluster(&self) -> bool {
        matches!(self, Self::Cluster { .. })
    }

    /// The effective request-plane role (`Role::All` for every in-process deployment).
    #[cfg(test)]
    pub(crate) fn role(&self) -> Role {
        match self {
            Self::InProcess { .. } => Role::All,
            Self::Cluster { role, .. } => *role,
        }
    }

    /// Whether this process can open and host live Space runtimes.
    pub(crate) fn hosts_spaces(&self) -> bool {
        !matches!(
            self,
            Self::Cluster {
                role: Role::Host,
                ..
            }
        )
    }

    /// Whether this process serves the Host control plane (`/api/host/*`, root domain).
    pub(crate) fn serves_host_plane(&self) -> bool {
        !matches!(
            self,
            Self::Cluster {
                role: Role::Space,
                ..
            }
        )
    }

    /// Whether this process exposes signed `/internal/*` Owner control endpoints.
    pub(crate) fn serves_internal_control(&self) -> bool {
        matches!(
            self,
            Self::Cluster {
                role: Role::All | Role::Space,
                ..
            }
        )
    }

    /// Whether SingleOrigin `/metrics` belongs to the default Space rather than the Host plane.
    pub(crate) fn serves_space_metrics(&self) -> bool {
        matches!(
            self,
            Self::InProcess { .. }
                | Self::Cluster {
                    role: Role::Space,
                    ..
                }
        )
    }

    /// Whether this process is a Cluster stateless Host Pod (`Role::Host`).
    pub(crate) fn is_stateless_host(&self) -> bool {
        matches!(
            self,
            Self::Cluster {
                role: Role::Host,
                ..
            }
        )
    }

    /// Returns the shared PostgreSQL Pod membership handle, when present.
    ///
    /// The snapshot pins one generation for the duration of the caller's
    /// check; a later replacement never mutates a node a caller already holds.
    #[cfg(feature = "postgres")]
    pub(crate) fn cluster_node(&self) -> Option<Arc<ClusterNode>> {
        self.node_slot().map(ClusterNodeSlot::current)
    }

    #[cfg(feature = "postgres")]
    fn node_slot(&self) -> Option<&ClusterNodeSlot> {
        match self {
            Self::InProcess { node } | Self::Cluster { node, .. } => node.as_ref(),
        }
    }

    /// Swaps in a freshly registered node generation.
    ///
    /// Returns whether this placement owns a replaceable node at all.
    #[cfg(feature = "postgres")]
    pub(crate) fn replace_cluster_node(&self, next: Arc<ClusterNode>) -> bool {
        let Some(slot) = self.node_slot() else {
            return false;
        };
        slot.replace(next);
        true
    }

    /// The dedicated heartbeat pool a replacement generation registers with.
    #[cfg(feature = "postgres")]
    pub(crate) fn heartbeat_pool(&self) -> Option<PgPool> {
        self.node_slot().map(ClusterNodeSlot::heartbeat_pool)
    }

    /// The fallback address a replacement generation advertises.
    #[cfg(feature = "postgres")]
    pub(crate) fn pod_addr(&self) -> Option<&str> {
        self.node_slot().map(ClusterNodeSlot::pod_addr)
    }

    /// Whether startup must spawn the periodic Cluster/fencing background loop.
    #[cfg(feature = "postgres")]
    pub(crate) fn needs_cluster_task(&self) -> bool {
        self.is_cluster() || self.cluster_node().is_some()
    }

    /// Whether this Pod's lease heartbeat watchdog has self-fenced.
    pub(crate) fn is_fenced(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.cluster_node().is_some_and(|node| node.is_fenced())
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    /// Whether this Pod's membership row is marked draining.
    pub(crate) fn is_node_draining(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.cluster_node().is_some_and(|node| node.is_draining())
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }
}

impl std::fmt::Debug for SpacePlacement {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InProcess { .. } => formatter
                .debug_struct("InProcess")
                .field("has_node", &{
                    #[cfg(feature = "postgres")]
                    {
                        self.cluster_node().is_some()
                    }
                    #[cfg(not(feature = "postgres"))]
                    {
                        false
                    }
                })
                .finish(),
            Self::Cluster { role, .. } => formatter
                .debug_struct("Cluster")
                .field("role", role)
                .field("has_node", &{
                    #[cfg(feature = "postgres")]
                    {
                        self.cluster_node().is_some()
                    }
                    #[cfg(not(feature = "postgres"))]
                    {
                        false
                    }
                })
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_matrix_matches_placement_and_role_contract() {
        let in_process = SpacePlacement::in_process();
        assert!(!in_process.is_cluster());
        assert_eq!(in_process.role(), Role::All);
        assert!(in_process.hosts_spaces());
        assert!(in_process.serves_host_plane());
        assert!(!in_process.serves_internal_control());
        assert!(in_process.serves_space_metrics());
        assert!(!in_process.is_stateless_host());
        assert!(!in_process.is_fenced());
        assert!(!in_process.is_node_draining());

        let cluster_all = SpacePlacement::cluster_for_test(Role::All);
        assert!(cluster_all.is_cluster());
        assert_eq!(cluster_all.role(), Role::All);
        assert!(cluster_all.hosts_spaces());
        assert!(cluster_all.serves_host_plane());
        assert!(cluster_all.serves_internal_control());
        assert!(!cluster_all.serves_space_metrics());
        assert!(!cluster_all.is_stateless_host());

        let cluster_host = SpacePlacement::cluster_for_test(Role::Host);
        assert!(cluster_host.is_cluster());
        assert_eq!(cluster_host.role(), Role::Host);
        assert!(!cluster_host.hosts_spaces());
        assert!(cluster_host.serves_host_plane());
        assert!(!cluster_host.serves_internal_control());
        assert!(!cluster_host.serves_space_metrics());
        assert!(cluster_host.is_stateless_host());

        let cluster_space = SpacePlacement::cluster_for_test(Role::Space);
        assert!(cluster_space.is_cluster());
        assert_eq!(cluster_space.role(), Role::Space);
        assert!(cluster_space.hosts_spaces());
        assert!(!cluster_space.serves_host_plane());
        assert!(cluster_space.serves_internal_control());
        assert!(cluster_space.serves_space_metrics());
        assert!(!cluster_space.is_stateless_host());
    }
}
