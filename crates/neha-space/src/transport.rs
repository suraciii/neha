//! Process-owned HTTP connection pools for hosted Spaces.
//!
//! The pools have different network policies, so they deliberately stay
//! separate. Model calls, catalog refreshes, MCP OAuth, Web Push, and Worker
//! Supervisor calls each retain the exact client builder their standalone path
//! used before hosting shared them.

use std::sync::Arc;

use reqwest::Client;

use crate::config::SecurityPolicy;
use neha_model_client::catalog::build_http_client as build_catalog_http_client;
use neha_model_client::{ModelClient, ModelError};
use neha_supervisor_client::build_http_client as build_worker_http_client;

/// A failure to build one process-owned HTTP pool.
#[derive(Debug, thiserror::Error)]
pub enum SharedTransportError {
    /// The Model provider pool could not be built.
    #[error("the Model HTTP pool could not be built: {0}")]
    Model(#[from] ModelError),
    /// The catalog pool could not be built.
    #[error("the catalog HTTP pool could not be built: {0}")]
    Catalog(#[from] reqwest::Error),
    /// The Worker Supervisor pool could not be built.
    #[error("the Worker Supervisor HTTP pool could not be built: {0}")]
    Worker(String),
}

/// The HTTP pools one Hosting instance shares with every Space it opens.
pub struct SharedTransport {
    model: Arc<ModelClient>,
    catalog: Arc<Client>,
    oauth: Arc<Client>,
    push: Arc<Client>,
    worker: Arc<Client>,
}

impl SharedTransport {
    /// Builds each pool once under the deployment's egress policy.
    pub fn new(security: SecurityPolicy) -> Result<Self, SharedTransportError> {
        let model = Arc::new(ModelClient::new(security.clone())?);
        let catalog = Arc::new(build_catalog_http_client(&security)?);
        let oauth = Arc::new(neha_mcp::oauth::build_http_client(&security));
        let push = Arc::new(crate::push::build_http_client());
        let worker = Arc::new(build_worker_http_client().map_err(SharedTransportError::Worker)?);

        Ok(Self {
            model,
            catalog,
            oauth,
            push,
            worker,
        })
    }

    /// Returns the one Model client every hosted Space shares.
    pub(crate) fn model_client(&self) -> Arc<ModelClient> {
        Arc::clone(&self.model)
    }

    /// Returns the catalog pool, which keeps the Model egress policy.
    pub(crate) fn catalog_http(&self) -> Arc<Client> {
        Arc::clone(&self.catalog)
    }

    /// Returns the OAuth pool, including its loopback and timeout policy.
    pub(crate) fn oauth_http(&self) -> Arc<Client> {
        Arc::clone(&self.oauth)
    }

    /// Returns the Web Push pool with its public-address resolver.
    pub(crate) fn push_http(&self) -> Arc<Client> {
        Arc::clone(&self.push)
    }

    /// Returns the Worker Supervisor pool with its own timeout.
    #[doc(hidden)]
    pub fn worker_http(&self) -> Arc<Client> {
        Arc::clone(&self.worker)
    }

    /// Returns the Model pool for strict-policy tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn model_http_for_test(&self) -> &Arc<Client> {
        self.model.http_for_test()
    }

    /// Returns the catalog pool for strict-policy tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn catalog_http_for_test(&self) -> &Arc<Client> {
        &self.catalog
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies_that_differ_never_share_a_pool() {
        let transport = SharedTransport::new(crate::config::SecurityPolicy::default())
            .expect("the shared HTTP pools");
        let pools = [
            transport.model.http_for_test(),
            &transport.catalog,
            &transport.oauth,
            &transport.push,
            &transport.worker,
        ];
        for (index, first) in pools.iter().enumerate() {
            for second in &pools[index + 1..] {
                assert!(!Arc::ptr_eq(first, second));
            }
        }
    }
}
