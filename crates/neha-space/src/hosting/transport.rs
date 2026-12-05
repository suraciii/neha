//! Process-owned HTTP connection pools for hosted Spaces.
//!
//! The pools have different network policies, so they deliberately stay
//! separate. Model calls, catalog refreshes, MCP OAuth, Web Push, and Worker
//! Supervisor calls each retain the exact client builder their standalone path
//! used before hosting shared them.

use std::sync::Arc;

use reqwest::Client;

use crate::model::{ModelClient, ModelError};

/// The HTTP pools one Hosting instance shares with every Space it opens.
pub(crate) struct SharedTransport {
    model: Arc<ModelClient>,
    catalog: Arc<Client>,
    oauth: Arc<Client>,
    push: Arc<Client>,
    worker: Arc<Client>,
}

impl SharedTransport {
    /// Builds each pool once, after the process-wide hosting policy is set.
    pub(crate) fn new() -> Result<Self, ModelError> {
        let model = Arc::new(ModelClient::new()?);
        let catalog =
            Arc::new(crate::catalog::build_http_client().map_err(|_| ModelError::Transport)?);
        let oauth = Arc::new(crate::oauth::build_http_client());
        let push = Arc::new(crate::push::build_http_client());
        let worker =
            Arc::new(crate::workers::build_http_client().map_err(|_| ModelError::Transport)?);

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
    pub(crate) fn worker_http(&self) -> Arc<Client> {
        Arc::clone(&self.worker)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies_that_differ_never_share_a_pool() {
        let transport = SharedTransport::new().expect("the shared HTTP pools");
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
