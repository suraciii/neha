//! Single-process channel fallbacks.

use super::*;
use neha_space::channel::offline::OfflineBackend;
use neha_space::home::Home;

impl Manager {
    /// Without PostgreSQL there is no cross-Space scan to run.
    pub(super) async fn try_reconcile_cross_space(
        &mut self,
        _hosting: &Arc<DeploymentRuntime>,
    ) -> Result<bool, HostingError> {
        Ok(false)
    }

    /// Without PostgreSQL, this Pod releases only its in-memory poll tasks.
    pub(super) async fn release_poller_leases_via_scan(
        &mut self,
        _hosting: &Arc<DeploymentRuntime>,
        _pod_id: &str,
    ) -> bool {
        false
    }
}

impl DeploymentRuntime {
    /// Routes one inbound message to the local Space runtime.
    pub(super) async fn route_inbound(
        self: &Arc<Self>,
        space: Id,
        inbound: ChannelInbound,
    ) -> Result<(), HostingError> {
        self.deliver_channel_inbound_local(space, inbound).await
    }

    /// This Pod always delivers locally, so it never forwards to a remote Owner.
    pub(super) async fn forward_to_remote_owner(
        self: &Arc<Self>,
        _space: Id,
        _inbound: &ChannelInbound,
    ) -> Result<bool, HostingError> {
        Ok(false)
    }

    /// Resolves the Space offline handle from its SQLite home.
    pub(super) async fn offline_backend(&self, space: Id) -> Result<OfflineBackend, String> {
        let home = Home::resolve(self.space_path(space)).map_err(|error| error.to_string())?;
        Ok(OfflineBackend::Sqlite { home, space })
    }
}

/// A Local or Standalone deployment has one poller and no election.
pub(super) async fn cluster_pods(_hosting: &Arc<DeploymentRuntime>) -> (Vec<String>, Option<i64>) {
    (Vec::new(), None)
}
