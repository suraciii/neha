//! Supervisor construction, reflector cache control, and Leader runtime.
//!
//! This module owns the process-local runtime: the injected Kubernetes
//! clients and reflectors, readiness and draining state, the per-generation
//! Leader loop, and the single-replica reconciliation spawn.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kube::Client;
use kube::api::Api;

use crate::cache::ReflectorCache;
use crate::config::Config;
use crate::error::Error;
use crate::leader::{LeaderRuntime, LeaderTasks};

use super::{RECONCILE_INTERVAL_SECS, REQUEST_BUDGET, SpaceLocks, Supervisor};

impl Supervisor {
    /// Builds a Supervisor over an injected Kubernetes client.
    #[must_use]
    pub fn new(client: Client, config: Config) -> Self {
        Self::with_unix_clock(client, config, Arc::new(unix_now))
    }

    /// Builds a Supervisor with an injectable Unix-second clock for tests.
    #[must_use]
    pub fn with_unix_clock(
        client: Client,
        config: Config,
        unix_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self::with_clients_and_clock(client.clone(), client, config, unix_clock)
    }

    /// Builds a Supervisor with separate authoritative and reflector clients.
    ///
    /// The main binary gives `client` bounded connect, read, and write timeouts
    /// so an issued write cannot stay in flight forever, while
    /// `reflector_client` keeps its read timeout unset so idle watch streams
    /// survive (the reflector bounds its own list and watch-open requests).
    #[must_use]
    pub fn with_reflector_client(client: Client, reflector_client: Client, config: Config) -> Self {
        Self::with_clients_and_clock(client, reflector_client, config, Arc::new(unix_now))
    }

    fn with_clients_and_clock(
        client: Client,
        reflector_client: Client,
        config: Config,
        unix_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        let cache = Arc::new(ReflectorCache::new(reflector_client, config.namespace()));
        let pods = Api::namespaced(client.clone(), config.namespace());
        let pvcs = Api::namespaced(client.clone(), config.namespace());
        let secrets = Api::namespaced(client.clone(), config.namespace());
        let jobs = Api::namespaced(client.clone(), config.namespace());
        let config_maps = Api::namespaced(client.clone(), config.namespace());
        let leader = Arc::new(LeaderRuntime::new(client, &config));
        Self {
            config,
            unix_clock,
            pods,
            pvcs,
            secrets,
            jobs,
            config_maps,
            cache,
            locks: Arc::new(SpaceLocks::default()),
            leader,
        }
    }

    /// Returns the deployment domain derived from the default public Host.
    #[must_use]
    pub fn public_base(&self) -> Option<&str> {
        self.config.public_base()
    }

    /// Starts the Pod and Job reflectors without waiting for their initial sync.
    pub fn start_cache(&self) {
        self.cache.start();
    }

    /// Stops the Pod and Job reflectors.
    pub fn stop_cache(&self) {
        self.cache.stop();
    }

    /// Returns whether both reflectors completed their initial list.
    #[must_use]
    pub fn cache_synced(&self) -> bool {
        self.cache.is_synced()
    }

    /// Waits until both reflectors completed their initial list.
    ///
    /// Mutating operations use this as their sync barrier. The HA layer uses it
    /// before it reports a newly elected leader as ready.
    pub async fn wait_cache_synced(&self) {
        self.cache.wait_synced().await;
    }

    /// Restarts the reflectors for a fresh list-watch sync.
    ///
    /// A promoted Standby calls this after it acquires the Lease so its first
    /// decision cannot be based on the previous Leader's stale watch view.
    pub async fn resync_cache(&self) {
        self.cache.resync().await;
    }

    /// Returns whether this replica participates in Leader election.
    #[must_use]
    pub fn leader_election_enabled(&self) -> bool {
        self.leader.enabled()
    }

    /// Returns whether this replica is a ready Leader.
    #[must_use]
    pub fn is_ready_leader(&self) -> bool {
        self.leader.is_ready_leader()
    }

    /// Returns whether this replica is draining for shutdown.
    #[must_use]
    pub fn is_draining(&self) -> bool {
        self.leader.draining()
    }

    /// Marks this replica as draining: `/readyz` returns 503 and new requests
    /// are refused while in-flight work completes.
    pub fn begin_draining(&self) {
        self.leader.begin_draining();
    }

    /// Returns the Leader election runtime.
    #[must_use]
    pub fn leader(&self) -> &LeaderRuntime {
        &self.leader
    }

    /// Fails closed unless this replica is the live, ready Leader.
    pub(crate) fn assert_live(&self) -> Result<(), Error> {
        self.leader.assert_live()
    }

    /// Runs one mutation against the current Leader generation.
    ///
    /// Dropping the future on generation loss stops every later write step and
    /// returns a retryable 503; the generation token is absent in
    /// single-replica mode, so the future simply runs to completion.
    pub(super) async fn run_live<'a, T>(
        &'a self,
        future: std::pin::Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>,
    ) -> Result<T, Error> {
        match self.leader.generation_token() {
            Some(token) => {
                tokio::select! {
                    result = future => result,
                    _ = token.cancelled() => Err(Error::NotLeader),
                }
            }
            None => future.await,
        }
    }

    /// Starts Leader election and the per-generation promotion and reconciliation work.
    ///
    /// Only call this when [`Self::leader_election_enabled`] is true.
    #[must_use]
    pub fn start_leader(self: &Arc<Self>) -> LeaderTasks {
        let election = self.leader.start_election();
        let supervisor = Arc::clone(self);
        let coordinator = tokio::spawn(async move { supervisor.run_leader_work().await });
        LeaderTasks::new(election, coordinator)
    }

    /// Promotes each acquired generation only after a fresh Reflector resync,
    /// then runs the legacy scan and periodic reconciliation while it is live.
    async fn run_leader_work(self: Arc<Self>) {
        let mut last_generation = 0_u64;
        loop {
            let Some((generation, token)) = self.leader.wait_for_promotion(last_generation).await
            else {
                return;
            };
            last_generation = generation;
            let started = tokio::time::Instant::now();
            tokio::select! {
                _ = token.cancelled() => {
                    tracing::warn!(
                        target: "neha::supervisor",
                        event = "supervisor.leader_promotion_aborted",
                        generation,
                        "the promoted generation was lost during the Reflector resync"
                    );
                    continue;
                }
                _ = self.resync_cache() => {}
            }
            let sync_millis = started.elapsed().as_millis();
            if !self.leader.mark_ready(generation) {
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.leader_promotion_aborted",
                    generation,
                    sync_millis,
                    "the promoted generation was lost before it became ready"
                );
                continue;
            }
            tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.leader_ready",
                generation,
                reflector_sync_ms = sync_millis,
                "the new Leader completed its Reflector resync"
            );
            self.run_leader_cycle(&token).await;
        }
    }

    /// Runs the per-Leader-generation legacy scan and periodic label reconciliation.
    async fn run_leader_cycle(&self, token: &tokio_util::sync::CancellationToken) {
        let mut ticker = tokio::time::interval(Duration::from_secs(RECONCILE_INTERVAL_SECS));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut legacy_done = false;
        loop {
            if token.is_cancelled() {
                return;
            }
            tokio::select! {
                _ = token.cancelled() => return,
                _ = ticker.tick() => {}
            }
            if !legacy_done {
                let started = tokio::time::Instant::now();
                match self.reconcile_legacy_once().await {
                    Ok(()) => {
                        legacy_done = true;
                        tracing::info!(
                            target: "neha::supervisor",
                            event = "supervisor.legacy_scan_completed",
                            elapsed_ms = started.elapsed().as_millis(),
                            "the new Leader completed its legacy reconciliation scan"
                        );
                    }
                    Err(Error::NotLeader) => return,
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::supervisor",
                            event = "supervisor.legacy_scan_failed",
                            error = %error,
                            "the legacy reconciliation scan failed; retrying on the next cycle"
                        );
                        continue;
                    }
                }
            }
            if let Err(error) = self.reconcile_namespace().await {
                if matches!(error, Error::NotLeader) {
                    return;
                }
                tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.reconcile_failed",
                    error = %error,
                    "Supervisor namespace reconciliation failed"
                );
            }
        }
    }

    /// Bounds the reflector sync barrier to one request budget.
    ///
    /// A Leader only serves mutations after its cache synced, so this is a
    /// failure path: if the API server cannot even list the namespace, the
    /// request returns a retryable 503 instead of holding its capacity permit
    /// until the operational readiness gate notices.
    pub(super) async fn wait_cache_before_mutation(&self) -> Result<(), Error> {
        tokio::time::timeout(REQUEST_BUDGET, self.cache.wait_synced())
            .await
            .map_err(|_| Error::PreparationTimeout)
    }

    /// Starts the single-replica reconciliation loop.
    ///
    /// Without Leader election this loop first runs the full legacy scan and
    /// retries it on each period until it succeeds, then reconciles the labeled
    /// intents and tombstones. With Leader election enabled it returns
    /// immediately: the promotion work in [`Self::start_leader`] owns the legacy
    /// scan and reconciliation for each Leader generation.
    pub fn spawn_reconciliation(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            if self.leader_election_enabled() {
                return;
            }
            let mut ticker = tokio::time::interval(Duration::from_secs(RECONCILE_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut legacy_done = false;
            loop {
                ticker.tick().await;
                if !legacy_done {
                    match self.reconcile_legacy_once().await {
                        Ok(()) => {
                            legacy_done = true;
                            tracing::info!(
                                target: "neha::supervisor",
                                event = "supervisor.legacy_scan_completed",
                                "the single-replica Supervisor completed its legacy reconciliation scan"
                            );
                        }
                        Err(Error::NotLeader) => continue,
                        Err(error) => {
                            tracing::warn!(
                                target: "neha::supervisor",
                                event = "supervisor.legacy_scan_failed",
                                %error,
                                "the legacy reconciliation scan failed; retrying on the next cycle"
                            );
                        }
                    }
                }
                if let Err(error) = self.reconcile_namespace().await {
                    if matches!(error, Error::NotLeader) {
                        continue;
                    }
                    tracing::warn!(%error, "Supervisor namespace reconciliation failed");
                }
            }
        })
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().try_into().unwrap_or(i64::MAX))
        .unwrap_or(0)
}
