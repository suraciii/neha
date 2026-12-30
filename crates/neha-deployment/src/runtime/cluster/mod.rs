//! Cluster coordination: the maintenance task, fencing and rejoin, Owner
//! lookup, cold wakeups, and PostgreSQL backend startup.
//!
//! This module always compiles so single-process deployments exercise the same
//! orchestration. The selected backend owns the PostgreSQL state; the local
//! backend is a zero-sized, short-circuiting fallback.

#[cfg(feature = "postgres")]
#[path = "postgres.rs"]
pub(crate) mod backend;
#[cfg(not(feature = "postgres"))]
#[path = "local.rs"]
pub(crate) mod backend;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;

use neha::id::Id;
use neha_host::HostStore;
use neha_host::auth::state::AuthStateBackend;
use neha_host::types::{BACKGROUND_STEP_TIMEOUT, ComputePoolConfig, Config, HostingError, Role};
use neha_space::DatabasePlan;
use neha_space::config::DeploymentMode;
use neha_space::space_backend::SpaceBackend;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub(crate) use backend::{
    ClusterHandle, ClusterNodeHandle, ClusterRejoin, available, node_is_fenced, node_pod_id,
};

use super::control::Owner;
use super::{
    BackgroundTaskGuard, DeploymentRuntime, LOCAL_GATEWAY_CONTROL_TIMEOUT, SpacePlacement,
};

/// The deployment database, Space backend, authentication state, and placement
/// one startup resolved.
pub(crate) struct OpenedBackend {
    pub(crate) store: HostStore,
    pub(crate) space_backend: Arc<dyn SpaceBackend>,
    pub(crate) auth_state: Arc<dyn AuthStateBackend>,
    pub(crate) placement: SpacePlacement,
    pub(crate) cluster_pool: neha_host::control_plane::ClusterPool,
}

/// A lease and its optional live Pod, as read in one snapshot.
pub(super) struct LeaseRow {
    owner_pod_id: Option<uuid::Uuid>,
    fencing_token: i64,
    pod_addr: Option<String>,
    pod_pool: Option<String>,
    live: Option<bool>,
}

impl DeploymentRuntime {
    /// Resolve one lease without activating a cold Space. Never redirect to a
    /// fenced generation of this same Pod while its old membership is expiring.
    pub(super) async fn owner_lookup(
        &self,
        space_id: Id,
    ) -> Result<(Owner, Option<String>), HostingError> {
        if !self.cp.cluster_pool.is_configured() {
            return Ok((Owner::Unavailable, None));
        }
        let Some(row) = self.lease_row(space_id).await? else {
            return Ok((Owner::Cold { epoch: 0 }, None));
        };
        let epoch = u64::try_from(row.fencing_token).unwrap_or(0);
        let Some(pod_id) = row.owner_pod_id else {
            return Ok((Owner::Cold { epoch }, None));
        };
        let owner = if node_pod_id(self) == Some(pod_id) {
            Owner::Local { epoch }
        } else if let Some(address) = row.pod_addr
            && !address.is_empty()
            && row.live == Some(true)
            && self.placement.pod_addr() != Some(address.as_str())
        {
            Owner::Remote { pod_id, address }
        } else {
            Owner::Unavailable
        };
        Ok((owner, row.pod_pool))
    }

    pub(crate) async fn owner(&self, space_id: Id) -> Result<Owner, HostingError> {
        Ok(self.owner_lookup(space_id).await?.0)
    }

    /// Runs one fencing, maintenance, and wakeup round of the Cluster task.
    pub(crate) async fn cluster_round(
        self: &Arc<Self>,
        scan_wakeups: bool,
        rejoin: &mut ClusterRejoin,
    ) -> Result<(), HostingError> {
        if self.cluster_node_round(rejoin).await? {
            return Ok(());
        }
        if !self.placement.has_cluster_node() {
            if self.placement.is_cluster() {
                self.retry_control_round().await?;
            }
            if self.placement.hosts_spaces() {
                self.reclaim_orphaned_opening().await;
            }
            if scan_wakeups {
                self.sweep_auth_state().await?;
            }
            return Ok(());
        }
        self.retry_control_round().await?;
        self.reclaim_orphaned_opening().await;
        if scan_wakeups {
            self.retry_pending_directory_syncs().await;
            self.sweep_auth_state().await?;
        }
        let closed = self
            .spaces
            .read()
            .await
            .iter()
            .filter(|(_, runtime)| runtime.is_closed_or_lost_ownership())
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in closed {
            if let Err(error) = self.unload_runtime(id, true, false, None).await {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.unload_space_failed",
                    space = %id,
                    error = %error,
                    "a closed Space could not finish its unload checkpoint"
                );
            }
        }
        if self.placement.is_cluster()
            && !self.placement.is_node_draining()
            && !self.cp.is_shutting_down()
        {
            let idle_window = self.passivation_idle;
            let idle = self
                .spaces
                .read()
                .await
                .iter()
                .filter(|(_, runtime)| runtime.passivation_due(idle_window))
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for id in idle {
                if let Err(error) = self.unload_runtime(id, true, true, None).await {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.passivate_space_failed",
                        space = %id,
                        error = %error,
                        "an idle Space could not finish its passivation checkpoint"
                    );
                }
            }
        }
        if scan_wakeups && self.wake_round().await? {
            self.reconcile_cluster_drift_if_due().await;
        }
        Ok(())
    }

    async fn sweep_auth_state(&self) -> Result<(), HostingError> {
        tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, self.cp.auth_state.sweep())
            .await
            .map_err(|_| HostingError::Message("the auth-state sweep timed out".to_owned()))?
            .map_err(|error| HostingError::Message(error.to_string()))?;
        Ok(())
    }

    async fn reconcile_cluster_drift_if_due(self: &Arc<Self>) {
        if self.cluster_fenced_or_draining() || !self.cluster_drift_reconcile_due() {
            return;
        }
        match tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, self.cp.maintenance().try_lock()).await
        {
            Ok(Ok(Some(_lease))) => {
                self.mark_cluster_drift_reconcile_ran();
                self.reconcile_drifted_space_directories().await;
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.directory_drift_lock_failed",
                    error = %error,
                    "could not acquire maintenance lock for directory drift recovery"
                );
            }
            Err(_) => {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.directory_drift_lock_failed",
                    "the directory drift maintenance lock timed out"
                );
            }
        }
    }

    /// Wakes one active Space through the Gateway, or locally when none exists.
    pub(crate) async fn wake_space(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        let pool = self.required_space_compute_pool(id).await?;
        if self.compute_pool_is_local(&pool) {
            if let Some(gateway) = self.gateway_url() {
                return self
                    .wake_space_through_gateway(id, gateway, LOCAL_GATEWAY_CONTROL_TIMEOUT)
                    .await;
            }
            return self.wake_space_local(id).await;
        }
        let gateway = self.gateway_url().ok_or_else(|| {
            HostingError::Unavailable(
                "the Space compute pool is remote but no Gateway URL is configured".to_owned(),
            )
        })?;
        self.wake_space_through_gateway(id, gateway, self.gateway_control_timeout)
            .await
    }

    pub(crate) async fn wake_space_through_gateway(
        self: &Arc<Self>,
        id: Id,
        gateway: &str,
        timeout: Duration,
    ) -> Result<(), HostingError> {
        let path = format!("/internal/spaces/{id}/wake");
        // A malformed Gateway origin or missing signing secret is a
        // configuration error that retrying the same request cannot fix.
        let target = Self::internal_target(gateway, &path, None)
            .map_err(|error| HostingError::WakeRejected(error.to_string()))?;
        let request = self
            .signed_internal_post(&target, timeout)
            .map_err(|error| HostingError::WakeRejected(error.to_string()))?;
        let response = request
            .send()
            .await
            .map_err(|error| HostingError::Message(format!("the Gateway wake failed: {error}")))?;
        let status = response.status();
        if !status.is_success() {
            let message = format!("the Gateway wake returned {status}");
            return Err(if wake_status_is_transient(status) {
                HostingError::Message(message)
            } else {
                HostingError::WakeRejected(message)
            });
        }
        Ok(())
    }

    /// Spawns the Cluster maintenance task, or returns `None` when this
    /// placement needs no Cluster loop or the build has no PostgreSQL backend.
    pub(crate) fn spawn_cluster_task(
        hosting: &Arc<Self>,
        mut stop: watch::Receiver<bool>,
    ) -> Option<JoinHandle<()>> {
        if !hosting.placement.needs_cluster_task() || !available() {
            return None;
        }
        let round_interval = hosting.cluster_round_interval;
        let cluster_hosting = Arc::downgrade(hosting);
        let cluster_guard = BackgroundTaskGuard(cluster_hosting.clone());
        Some(tokio::spawn(async move {
            let _fatal = cluster_guard;
            let mut ticks = 0_u8;
            let mut rejoin = Default::default();
            loop {
                if *stop.borrow() {
                    break;
                }
                let Some(hosting) = cluster_hosting.upgrade() else {
                    break;
                };
                let result = hosting
                    .cluster_round(ticks.is_multiple_of(5), &mut rejoin)
                    .await;
                let fatal = hosting.is_internally_fatal();
                if let Err(error) = result
                    && !fatal
                {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.maintenance_failed",
                        error = %error,
                        "Cluster maintenance will be retried"
                    );
                }
                drop(hosting);
                if fatal || *stop.borrow() {
                    break;
                }
                ticks = ticks.wrapping_add(1);
                tokio::select! {
                    biased;
                    changed = stop.changed() => {
                        if changed.is_err() || *stop.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(round_interval) => {}
                }
            }
        }))
    }
}

/// Whether a Gateway wake refusal may clear while the cold Owner opens.
///
/// Server errors, request timeouts, misdirected-owner handovers, and throttling
/// are retried within the provision deadline; a deterministic refusal such as a
/// bad signature or an unknown route is surfaced instead of being masked as a
/// pending Owner.
pub(crate) fn wake_status_is_transient(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT
                | StatusCode::MISDIRECTED_REQUEST
                | StatusCode::TOO_MANY_REQUESTS
        )
}

/// Resolves the deployment database and backend-specific state at startup.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_backend(
    database_plan: &DatabasePlan,
    deployment: DeploymentMode,
    role: Role,
    config: &Config,
    pool_config: &ComputePoolConfig,
    hosts_spaces: bool,
    addr: SocketAddr,
    #[cfg(any(test, feature = "test-support"))] fast_sqlite_for_test: bool,
) -> Result<OpenedBackend, HostingError> {
    backend::open_backend(
        database_plan,
        deployment,
        role,
        config,
        pool_config,
        hosts_spaces,
        addr,
        #[cfg(any(test, feature = "test-support"))]
        fast_sqlite_for_test,
    )
    .await
}
