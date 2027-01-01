//! Single-process fallback for the Cluster seams.
//!
//! Deployments built without the `postgres` feature never own a Pod lease or
//! a Cluster control pool, so every PostgreSQL-shaped step short-circuits with
//! the same answer the runtime used before Cluster support existed.

use std::net::SocketAddr;
use std::sync::Arc;

use neha::id::Id;
use neha_host::HostStore;
use neha_host::types::{ComputePoolConfig, Config, HostingError, Role};
use neha_space::DatabasePlan;
use neha_space::config::DeploymentMode;
use neha_space::space_backend::SpaceBackend;

use super::super::{DeploymentRuntime, SpacePlacement};
use super::OpenedBackend;
use crate::runtime::space_import::{BodyReader, ImportError, ImportTarget};

/// No Pod membership handle exists without the PostgreSQL backend.
pub(crate) type ClusterNodeHandle = Arc<std::convert::Infallible>;

/// A zero-sized membership handle for a single-process placement.
#[derive(Default)]
pub(crate) struct ClusterHandle;

impl ClusterHandle {
    pub(crate) fn empty() -> Self {
        Self
    }

    pub(crate) fn has_node(&self) -> bool {
        false
    }

    pub(crate) fn node(&self) -> Option<ClusterNodeHandle> {
        None
    }

    pub(crate) fn pod_addr(&self) -> Option<&str> {
        None
    }

    pub(crate) fn is_fenced(&self) -> bool {
        false
    }

    pub(crate) fn is_draining(&self) -> bool {
        false
    }
}

/// Rejoin scheduling has no meaning without a rejoinable Pod identity.
#[derive(Default)]
pub(crate) struct ClusterRejoin;

/// Whether one Pod membership generation self-fenced.
pub(crate) fn node_is_fenced(_node: &ClusterNodeHandle) -> bool {
    false
}

/// The Pod identity a running deployment reports to the channel poller.
pub(crate) fn node_pod_id(_hosting: &DeploymentRuntime) -> Option<uuid::Uuid> {
    None
}

/// This build has no PostgreSQL backend.
pub(crate) const fn available() -> bool {
    false
}

impl DeploymentRuntime {
    pub(super) async fn lease_row(
        &self,
        _space_id: Id,
    ) -> Result<Option<super::LeaseRow>, HostingError> {
        Ok(None)
    }

    pub(crate) async fn pending_worker_cleanup_still_present(
        &self,
        _space_id: Id,
        _epoch: u64,
        _deadline: tokio::time::Instant,
    ) -> bool {
        false
    }

    pub(crate) async fn fence_space(&self, _id: Id) -> Result<u64, HostingError> {
        Ok(0)
    }

    pub(crate) async fn fence_space_with_worker_cleanup(
        &self,
        _id: Id,
        _keep_data: bool,
    ) -> Result<u64, HostingError> {
        Ok(0)
    }

    pub(crate) async fn retry_pending_worker_cleanups(&self) -> Result<(), HostingError> {
        Ok(())
    }

    pub(crate) async fn confirm_worker_cleanup(&self, _id: Id, _epoch: u64) -> Result<(), String> {
        Ok(())
    }

    pub(crate) async fn healthy_space_node(
        &self,
        _compute_pool: &str,
    ) -> Result<String, HostingError> {
        Err(HostingError::Unavailable(
            "the Cluster has no Space membership".to_owned(),
        ))
    }

    pub(crate) async fn cluster_node_round(
        self: &Arc<Self>,
        _rejoin: &mut ClusterRejoin,
    ) -> Result<bool, HostingError> {
        Ok(false)
    }

    pub(crate) async fn wake_round(self: &Arc<Self>) -> Result<bool, HostingError> {
        Ok(false)
    }

    pub(crate) async fn finish_cluster_task(&self, task: tokio::task::JoinHandle<()>) {
        task.abort();
    }

    pub(crate) async fn drain_cluster_node_marker(&self) {}

    pub(crate) async fn leave_cluster_node(&self) {}

    pub(in crate::runtime) async fn cleanup_creating_space_artifacts(&self, space_id: Id) -> bool {
        self.cleanup_sqlite_creating_space_contents(space_id);
        self.remove_space_directory(space_id).await.is_ok()
    }
}

impl ImportTarget {
    pub(in crate::runtime) async fn import(
        &self,
        hosting: &Arc<DeploymentRuntime>,
        archive: BodyReader,
        space_id: Id,
        owner_subject: &str,
        owner_display_name: &str,
    ) -> Result<(), ImportError> {
        crate::runtime::space_import::import_sqlite_target(
            self,
            hosting,
            archive,
            space_id,
            owner_subject,
            owner_display_name,
        )
        .await
    }
}

/// Resolves the deployment database and placement at startup.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_backend(
    database_plan: &DatabasePlan,
    _deployment: DeploymentMode,
    _role: Role,
    config: &Config,
    _pool_config: &ComputePoolConfig,
    _hosts_spaces: bool,
    _addr: SocketAddr,
    #[cfg(any(test, feature = "test-support"))] fast_sqlite_for_test: bool,
) -> Result<OpenedBackend, HostingError> {
    if database_plan.is_postgres() {
        return Err(HostingError::Message(
            "this build has no PostgreSQL backend; rebuild with the postgres feature".to_owned(),
        ));
    }
    #[cfg(any(test, feature = "test-support"))]
    let store = if fast_sqlite_for_test {
        HostStore::open_fast_for_test(&config.root).await?
    } else {
        HostStore::open(&config.root).await?
    };
    #[cfg(not(any(test, feature = "test-support")))]
    let store = HostStore::open(&config.root).await?;
    let space_backend: Arc<dyn SpaceBackend> = Arc::new(
        neha_space::space_backend::SqliteSpaceBackend::new(config.root.join("spaces")),
    );
    let auth_state = neha_host::auth::state::local();
    Ok(OpenedBackend {
        store,
        space_backend,
        auth_state,
        placement: SpacePlacement::in_process(),
        cluster_pool: neha_host::control_plane::ClusterPool::Local,
    })
}
