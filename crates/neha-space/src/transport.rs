//! Process-owned HTTP connection pools for hosted Spaces.
//!
//! The pools have different network policies, so they deliberately stay
//! separate. Model calls, catalog refreshes, MCP OAuth, Web Push, and Worker
//! Supervisor calls each retain the exact client builder their standalone path
//! used before hosting shared them.

use std::sync::{Arc, OnceLock};

use reqwest::Client;

use crate::config::SecurityPolicy;
#[cfg(any(test, feature = "test-support"))]
use neha_model_client::catalog::build_http_client as build_catalog_http_client;
use neha_model_client::{ModelClient, ModelError};
use neha_supervisor_client::build_http_client as build_worker_http_client;

mod direct_revocations;

pub use direct_revocations::direct_peers_notify;
pub(crate) use direct_revocations::{
    note_revoked_computer, note_revoked_session, peer_is_withdrawn,
};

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
///
/// Each pool is built lazily on first use so a Hosting instance (and tests) do
/// not load system TLS roots four times upfront for pools that are never used.
pub struct SharedTransport {
    #[cfg(any(test, feature = "test-support"))]
    security: SecurityPolicy,
    model: Arc<ModelClient>,
    catalog: Arc<OnceLock<Arc<Client>>>,
    oauth: Arc<OnceLock<Arc<Client>>>,
    push: Arc<OnceLock<Arc<Client>>>,
    worker: OnceLock<Arc<Client>>,
}

impl SharedTransport {
    /// Validates the deployment's egress policy and prepares lazy shared pools.
    pub fn new(security: SecurityPolicy) -> Result<Self, SharedTransportError> {
        #[cfg(any(test, feature = "test-support"))]
        let model = Arc::new(ModelClient::fast_retry_with_policy(security.clone())?);
        #[cfg(not(any(test, feature = "test-support")))]
        let model = Arc::new(ModelClient::new(security)?);

        Ok(Self {
            #[cfg(any(test, feature = "test-support"))]
            security,
            model,
            catalog: Arc::new(OnceLock::new()),
            oauth: Arc::new(OnceLock::new()),
            push: Arc::new(OnceLock::new()),
            worker: OnceLock::new(),
        })
    }

    /// Returns a Space-scoped Model client backed by the shared HTTP pools with
    /// isolated per-Space web search cool down and native-search caches.
    pub(crate) fn model_client(&self) -> Arc<ModelClient> {
        Arc::new(self.model.with_isolated_caches())
    }

    #[cfg(any(test, feature = "test-support"))]
    fn catalog_pool(&self) -> &Arc<Client> {
        self.catalog.get_or_init(|| {
            Arc::new(
                build_catalog_http_client(&self.security)
                    .expect("catalog HTTP pool validated by SharedTransport::new"),
            )
        })
    }

    /// Returns the lazy shared catalog pool slot.
    pub(crate) fn catalog_http_slot(&self) -> Arc<OnceLock<Arc<Client>>> {
        Arc::clone(&self.catalog)
    }

    /// Returns the lazy shared OAuth pool slot.
    pub(crate) fn oauth_http_slot(&self) -> Arc<OnceLock<Arc<Client>>> {
        Arc::clone(&self.oauth)
    }

    /// Returns the lazy shared Web Push pool slot.
    pub(crate) fn push_http_slot(&self) -> Arc<OnceLock<Arc<Client>>> {
        Arc::clone(&self.push)
    }

    /// Returns the catalog pool, which keeps the Model egress policy.
    #[cfg(test)]
    pub(crate) fn catalog_http(&self) -> Arc<Client> {
        Arc::clone(self.catalog_pool())
    }

    /// Returns the OAuth pool, including its loopback and timeout policy.
    #[cfg(test)]
    pub(crate) fn oauth_http(&self) -> Arc<Client> {
        Arc::clone(
            self.oauth
                .get_or_init(|| Arc::new(neha_mcp::oauth::build_http_client(&self.security))),
        )
    }

    /// Returns the Web Push pool with its public-address resolver.
    #[cfg(test)]
    pub(crate) fn push_http(&self) -> Arc<Client> {
        Arc::clone(
            self.push
                .get_or_init(|| Arc::new(crate::push::build_http_client())),
        )
    }

    /// Returns the Worker Supervisor pool with its own timeout.
    #[doc(hidden)]
    pub fn worker_http(&self) -> Arc<Client> {
        Arc::clone(
            self.worker
                .get_or_init(|| Arc::new(build_worker_http_client().expect("worker HTTP pool"))),
        )
    }

    /// Returns the Model pool for strict-policy tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn model_http_for_test(&self) -> &Arc<Client> {
        self.model.http_for_test()
    }

    /// Returns the catalog pool for strict-policy tests.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn catalog_http_for_test(&self) -> &Arc<Client> {
        self.catalog_pool()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies_that_differ_never_share_a_pool() {
        let transport = SharedTransport::new(crate::config::SecurityPolicy::default())
            .expect("the shared HTTP pools");
        let catalog = transport.catalog_http();
        let oauth = transport.oauth_http();
        let push = transport.push_http();
        let worker = transport.worker_http();
        let pools = [
            transport.model.http_for_test(),
            &catalog,
            &oauth,
            &push,
            &worker,
        ];
        for (index, first) in pools.iter().enumerate() {
            for second in &pools[index + 1..] {
                assert!(!Arc::ptr_eq(first, second));
            }
        }
    }

    #[test]
    fn model_client_shares_http_pool_with_isolated_web_caches() {
        let transport = SharedTransport::new(crate::config::SecurityPolicy::default())
            .expect("the shared HTTP pools");
        let space_a = transport.model_client();
        let space_b = transport.model_client();

        assert!(
            Arc::ptr_eq(space_a.http_for_test(), space_b.http_for_test()),
            "hosted Spaces must reuse the shared Model HTTP connection pool"
        );

        let err = neha_model_client::web::WebError::Http {
            status: 429,
            detail: "rate limited".to_owned(),
            retry_after: None,
        };
        space_a.record_search_failure(
            neha_model_client::SearchBackend::Tavily,
            "https://api.tavily.com",
            &err,
        );
        assert!(
            space_a.is_search_cooling_down(
                neha_model_client::SearchBackend::Tavily,
                "https://api.tavily.com",
            ),
            "Space A should cool down after a 429"
        );
        assert!(
            !space_b.is_search_cooling_down(
                neha_model_client::SearchBackend::Tavily,
                "https://api.tavily.com",
            ),
            "Space A's search cool down must not bleed into Space B"
        );

        space_a.block_native_search(
            "provider-1",
            "https://api.example.test",
            "model-x",
            std::time::Duration::from_secs(1800),
        );
        assert!(
            space_a.native_search_is_blocked("provider-1", "https://api.example.test", "model-x"),
            "Space A should remember native search refusal"
        );
        assert!(
            !space_b.native_search_is_blocked("provider-1", "https://api.example.test", "model-x"),
            "Space A's native search block must not bleed into Space B"
        );
    }
}
