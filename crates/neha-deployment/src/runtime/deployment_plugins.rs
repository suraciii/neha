//! The Deployment plugin snapshot seam a Space reads at each command entry.
//!
//! The Control Plane owns the effective Deployment plugin settings and OAuth
//! clients; this adapter reads them directly from the Host store (local SQLite
//! or a shared PostgreSQL pool) so a Console change reaches every Space of a
//! Deployment without reopening it.

use neha_space::seam::{BoxFuture, DeploymentPluginSnapshot, DeploymentPlugins};

use super::DeploymentRuntime;

impl DeploymentPlugins for DeploymentRuntime {
    fn snapshot<'a>(&'a self) -> BoxFuture<'a, Result<DeploymentPluginSnapshot, String>> {
        Box::pin(self.deployment_plugin_snapshot())
    }
}

impl DeploymentRuntime {
    /// Reads one consistent snapshot of the effective plugin settings and OAuth
    /// clients.
    async fn deployment_plugin_snapshot(&self) -> Result<DeploymentPluginSnapshot, String> {
        let (plugins, oauth_clients, allowed_mcp_domains) = self
            .cp
            .effective_deployment_plugins()
            .await
            .map_err(|error| error.to_string())?;
        Ok(DeploymentPluginSnapshot {
            plugins,
            oauth_clients,
            allowed_mcp_domains,
        })
    }
}
