//! Space placement seam: makes impossible `(DeploymentMode, Role)` states
//! unrepresentable and replaces scattered `role` / `is_cluster()` / `cluster_node`
//! checks with cohesive capability predicates.

use neha_host::types::Role;

use super::cluster::{ClusterHandle, ClusterNodeHandle};

/// Where Spaces execute and which request planes this process serves.
///
/// A Local or Standalone placement always has `Role::All` and runs every Space
/// in-process. A Multi-Pod Cluster placement carries its request-plane role and
/// the shared PostgreSQL Pod membership handle.
pub(crate) struct SpacePlacement {
    cluster: bool,
    role: Role,
    node: ClusterHandle,
}

impl SpacePlacement {
    /// Local or SQLite-backed Standalone placement: all planes run in-process.
    pub(crate) fn in_process() -> Self {
        Self {
            cluster: false,
            role: Role::All,
            node: ClusterHandle::empty(),
        }
    }

    /// Whether this deployment runs in multi-Pod Cluster mode.
    pub(crate) fn is_cluster(&self) -> bool {
        self.cluster
    }

    /// The effective request-plane role (`Role::All` for every in-process deployment).
    #[cfg(test)]
    pub(crate) fn role(&self) -> Role {
        self.role
    }

    /// Whether this process can open and host live Space runtimes.
    pub(crate) fn hosts_spaces(&self) -> bool {
        !(self.cluster && self.role == Role::Host)
    }

    /// Whether this process serves the Host control plane (`/api/host/*`, root domain).
    pub(crate) fn serves_host_plane(&self) -> bool {
        !(self.cluster && self.role == Role::Space)
    }

    /// Whether this process exposes signed `/internal/*` Owner control endpoints.
    pub(crate) fn serves_internal_control(&self) -> bool {
        self.cluster && matches!(self.role, Role::All | Role::Space)
    }

    /// Whether SingleOrigin `/metrics` belongs to the default Space rather than the Host plane.
    pub(crate) fn serves_space_metrics(&self) -> bool {
        !self.cluster || self.role == Role::Space
    }

    /// Whether this process is a Cluster stateless Host Pod (`Role::Host`).
    pub(crate) fn is_stateless_host(&self) -> bool {
        self.cluster && self.role == Role::Host
    }

    /// Returns the shared PostgreSQL Pod membership handle, when present.
    ///
    /// The snapshot pins one generation for the duration of the caller's
    /// check; a later replacement never mutates a node a caller already holds.
    pub(crate) fn cluster_node(&self) -> Option<ClusterNodeHandle> {
        self.node.node()
    }

    /// Whether this placement carries a Cluster Pod membership handle.
    pub(crate) fn has_cluster_node(&self) -> bool {
        self.node.has_node()
    }

    /// Whether startup must spawn the periodic Cluster/fencing background loop.
    pub(crate) fn needs_cluster_task(&self) -> bool {
        self.cluster || self.node.has_node()
    }

    /// Whether this Pod's lease heartbeat watchdog has self-fenced.
    pub(crate) fn is_fenced(&self) -> bool {
        self.node.is_fenced()
    }

    /// Whether this Pod's membership row is marked draining.
    pub(crate) fn is_node_draining(&self) -> bool {
        self.node.is_draining()
    }

    /// The address shared by this Pod and its previous membership generations.
    pub(crate) fn pod_addr(&self) -> Option<&str> {
        self.node.pod_addr()
    }

    /// Builds a Cluster placement without a live `ClusterNode` for unit tests.
    #[cfg(test)]
    pub(crate) fn cluster_for_test(role: Role) -> Self {
        Self {
            cluster: true,
            role,
            node: ClusterHandle::empty(),
        }
    }
}

/// Multi-Pod and PostgreSQL-backed Standalone placements carry a Cluster node.
#[cfg(feature = "postgres")]
impl SpacePlacement {
    /// The opaque Cluster membership and wake state this placement owns.
    pub(crate) fn cluster_handle(&self) -> &ClusterHandle {
        &self.node
    }

    /// PostgreSQL-backed Standalone placement: all planes run in-process while
    /// sharing one Pod registration and heartbeat task across Spaces.
    pub(crate) fn in_process_with_node(
        node: std::sync::Arc<neha_record_sql::postgres::cluster::ClusterNode>,
    ) -> Self {
        Self {
            cluster: false,
            role: Role::All,
            node: ClusterHandle::from_node(Some(node)),
        }
    }

    /// Multi-Pod Cluster placement for one request-plane role.
    ///
    /// A stateless `Role::Host` Pod never holds a Space lease node.
    pub(crate) fn cluster(
        role: Role,
        node: Option<std::sync::Arc<neha_record_sql::postgres::cluster::ClusterNode>>,
    ) -> Self {
        Self {
            cluster: true,
            role,
            node: if role == Role::Host {
                ClusterHandle::empty()
            } else {
                ClusterHandle::from_node(node)
            },
        }
    }

    /// Builds a Cluster placement with a live `ClusterNode` for unit tests.
    #[cfg(all(test, feature = "postgres"))]
    pub(crate) fn cluster_with_node_for_test(
        role: Role,
        node: std::sync::Arc<neha_record_sql::postgres::cluster::ClusterNode>,
    ) -> Self {
        Self {
            cluster: true,
            role,
            node: if role == Role::Host {
                ClusterHandle::empty()
            } else {
                ClusterHandle::from_node(Some(node))
            },
        }
    }

    /// Swaps in a freshly registered node generation.
    ///
    /// Returns whether this placement owns a replaceable node at all.
    pub(crate) fn replace_cluster_node(
        &self,
        next: std::sync::Arc<neha_record_sql::postgres::cluster::ClusterNode>,
    ) -> bool {
        self.node.replace_node(next)
    }

    /// The dedicated heartbeat pool a replacement generation registers with.
    pub(crate) fn heartbeat_pool(&self) -> Option<sqlx::postgres::PgPool> {
        self.node.heartbeat_pool()
    }

    /// Installs the explicit PostgreSQL pools a test Cluster deployment uses
    /// for delegated Space opens.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_cluster_test_pool(
        &self,
        pool: sqlx::postgres::PgPool,
        control: sqlx::postgres::PgPool,
    ) {
        self.node.set_test_pool(pool, control);
    }

    /// The explicit PostgreSQL pools one test Cluster deployment opened with.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn cluster_test_pool(
        &self,
    ) -> Option<(sqlx::postgres::PgPool, sqlx::postgres::PgPool)> {
        self.node.test_pool()
    }
}

impl std::fmt::Debug for SpacePlacement {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.cluster {
            formatter
                .debug_struct("Cluster")
                .field("role", &self.role)
                .field("has_node", &self.node.has_node())
                .finish()
        } else {
            formatter
                .debug_struct("InProcess")
                .field("has_node", &self.node.has_node())
                .finish()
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
