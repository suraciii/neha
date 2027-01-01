//! PostgreSQL Cluster state: the membership generation handle, Owner lookup,
//! fencing and rejoin, the wake scanner, and backend startup.

use neha_host::control_plane::ClusterPool;
use std::sync::RwLock;

use neha_record_sql::postgres::cluster::ClusterNode;
use neha_space::space_backend::{SpaceBackend, SqliteSpaceBackend};
use sqlx::Row as _;
use sqlx::postgres::PgPool;

use super::super::*;
use super::OpenedBackend;
use crate::runtime::space_import::{BodyReader, ImportError, ImportTarget, transfer_import_error};

/// The shared PostgreSQL Pod membership handle a placement carries.
pub(crate) type ClusterNodeHandle = Arc<ClusterNode>;

/// Whether one Pod membership generation self-fenced.
pub(crate) fn node_is_fenced(node: &ClusterNodeHandle) -> bool {
    node.is_fenced()
}

/// The Pod identity a running deployment reports to the channel poller.
pub(crate) fn node_pod_id(hosting: &DeploymentRuntime) -> Option<uuid::Uuid> {
    hosting.placement.cluster_node().map(|node| node.pod_id())
}

/// This build has the PostgreSQL backend.
pub(crate) const fn available() -> bool {
    true
}

/// One deployment's replaceable `ClusterNode` generation.
///
/// A fenced generation can never un-fence itself. Recovery registers a new
/// node under a fresh `pod_id` and swaps it in atomically while every reader
/// takes a cheap snapshot of whichever generation is current.
struct ClusterNodeSlot {
    node: RwLock<Arc<ClusterNode>>,
    heartbeat_pool: PgPool,
    pod_addr: String,
}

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

    fn heartbeat_pool(&self) -> PgPool {
        self.heartbeat_pool.clone()
    }

    fn pod_addr(&self) -> &str {
        &self.pod_addr
    }
}

/// The Cluster state one `SpacePlacement` owns.
///
/// Without a live Pod generation the wake scan keeps its Pod-local cursor and
/// fast-path probe here, so the placement never carries optional PostgreSQL
/// fields in the unconditional runtime.
pub(crate) struct ClusterHandle {
    node: Option<ClusterNodeSlot>,
    wake_cursor: std::sync::Mutex<Option<Id>>,
    wake_scan_fast_path: std::sync::Mutex<Option<bool>>,
    #[cfg(any(test, feature = "test-support"))]
    test_pool: std::sync::Mutex<Option<(PgPool, PgPool)>>,
}

impl ClusterHandle {
    pub(crate) fn empty() -> Self {
        Self {
            node: None,
            wake_cursor: std::sync::Mutex::new(None),
            wake_scan_fast_path: std::sync::Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            test_pool: std::sync::Mutex::new(None),
        }
    }

    pub(crate) fn from_node(node: Option<Arc<ClusterNode>>) -> Self {
        let mut handle = Self::empty();
        handle.node = node.map(ClusterNodeSlot::from_node);
        handle
    }

    pub(crate) fn has_node(&self) -> bool {
        self.node.is_some()
    }

    pub(crate) fn node(&self) -> Option<ClusterNodeHandle> {
        self.node.as_ref().map(ClusterNodeSlot::current)
    }

    pub(crate) fn is_fenced(&self) -> bool {
        self.node
            .as_ref()
            .is_some_and(|slot| slot.current().is_fenced())
    }

    pub(crate) fn is_draining(&self) -> bool {
        self.node
            .as_ref()
            .is_some_and(|slot| slot.current().is_draining())
    }

    pub(crate) fn replace_node(&self, next: Arc<ClusterNode>) -> bool {
        let Some(slot) = &self.node else {
            return false;
        };
        slot.replace(next);
        true
    }

    pub(crate) fn heartbeat_pool(&self) -> Option<PgPool> {
        self.node.as_ref().map(ClusterNodeSlot::heartbeat_pool)
    }

    pub(crate) fn pod_addr(&self) -> Option<&str> {
        self.node.as_ref().map(ClusterNodeSlot::pod_addr)
    }

    #[cfg(test)]
    pub(crate) fn reset_wake_scan_fast_path(&self) {
        *self
            .wake_scan_fast_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_test_pool(&self, pool: PgPool, control: PgPool) {
        *self
            .test_pool
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((pool, control));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn test_pool(&self) -> Option<(PgPool, PgPool)> {
        self.test_pool
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// How long a fenced Pod may take to unload its Spaces before the cluster task
/// treats the unload as wedged and reports a fatal internal failure.
pub(crate) const FENCED_UNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// How long one background cold-wake activation may run before it is
/// cancelled; its due wakeup stays pending for the next scanner round.
const WAKE_ACTIVATION_TIMEOUT: Duration = Duration::from_secs(120);

/// How many cold-wake activations may be in flight at once so a PostgreSQL
/// recovery does not stampede the database, S3, and Worker APIs.
pub(crate) const MAX_CONCURRENT_WAKES: usize = 4;

/// The backoff ladder for re-registering a fenced Pod under a new `pod_id`.
const REJOIN_BACKOFF: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
    Duration::from_secs(30),
];

/// How many consecutive failed rejoins pass between warning logs.
const REJOIN_WARN_EVERY: u32 = 10;

/// How long shutdown lets the Cluster task finish a rejoin drain already in
/// progress before aborting it, so a fresh identity is not left `draining =
/// false` in `cluster_nodes`.
const CLUSTER_TASK_GRACE: Duration = Duration::from_secs(3);

/// The rejoin schedule the cluster task keeps for one fenced Pod generation.
#[derive(Default)]
pub(crate) struct ClusterRejoin {
    failures: u32,
    next_attempt: Option<tokio::time::Instant>,
    fence_logged: bool,
}

impl ClusterRejoin {
    fn ready(&self, now: tokio::time::Instant) -> bool {
        self.next_attempt.is_none_or(|next| now >= next)
    }

    fn should_log_failure(&self) -> bool {
        self.failures <= 1 || self.failures.is_multiple_of(REJOIN_WARN_EVERY)
    }

    fn record_failure(&mut self, old_pod_id: uuid::Uuid) {
        let index = usize::try_from(self.failures).unwrap_or(usize::MAX);
        let base = REJOIN_BACKOFF[index.min(REJOIN_BACKOFF.len() - 1)];
        let seed = u64::from(old_pod_id.as_bytes()[0]);
        let jitter_ms = (seed * 2 + u64::from(self.failures)) % 500;
        self.failures = self.failures.saturating_add(1);
        self.next_attempt =
            Some(tokio::time::Instant::now() + base + Duration::from_millis(jitter_ms));
    }

    fn record_success(&mut self) {
        *self = Self::default();
    }
}

impl DeploymentRuntime {
    pub(super) async fn lease_row(
        &self,
        space_id: Id,
    ) -> Result<Option<super::LeaseRow>, HostingError> {
        let ClusterPool::Postgres(pool) = &self.cp.cluster_pool else {
            return Ok(None);
        };
        let sql = format!(
            "SELECT sl.owner_pod_id, sl.fencing_token, cn.pod_addr, \
             cn.compute_pool AS pod_pool, \
             (cn.last_heartbeat >= now() - interval '{} seconds') AS live \
             FROM space_leases sl LEFT JOIN cluster_nodes cn ON cn.pod_id = sl.owner_pod_id \
             WHERE sl.space_id = $1",
            neha::cluster::CLUSTER_LEASE_TTL_SECS,
        );
        let row = tokio::time::timeout(neha_host::types::BACKGROUND_STEP_TIMEOUT, async {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(pool, space_id)
                .await
                .map_err(|error| {
                    HostingError::Message(format!("the Space Owner lookup failed: {error}"))
                })?;
            let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(*space_id.as_uuid())
                .try_map(|row: sqlx::postgres::PgRow| {
                    Ok(super::LeaseRow {
                        owner_pod_id: row.try_get("owner_pod_id")?,
                        fencing_token: row.try_get("fencing_token")?,
                        pod_addr: row.try_get("pod_addr")?,
                        pod_pool: row.try_get("pod_pool")?,
                        live: row.try_get("live")?,
                    })
                })
                .fetch_optional(tx.conn_mut())
                .await
                .map_err(|error| {
                    HostingError::Message(format!("the Space Owner lookup failed: {error}"))
                })?;
            tx.commit().await.map_err(|error| {
                HostingError::Message(format!("the Space Owner lookup failed: {error}"))
            })?;
            Ok::<_, HostingError>(row)
        })
        .await
        .map_err(|_| HostingError::Message("the Space Owner lookup timed out".to_owned()))??;
        Ok(row)
    }

    /// Whether a fenced Space still has durable Worker cleanup for `epoch`.
    pub(crate) async fn pending_worker_cleanup_still_present(
        &self,
        space_id: Id,
        epoch: u64,
        deadline: tokio::time::Instant,
    ) -> bool {
        let ClusterPool::Postgres(pool) = &self.cp.cluster_pool else {
            return false;
        };
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return true;
        }
        match tokio::time::timeout(
            remaining,
            neha_record_sql::postgres::cluster::pending_worker_cleanup(pool, space_id),
        )
        .await
        {
            Ok(Ok(Some((current, _)))) => current == epoch,
            Ok(Ok(None)) => false,
            Ok(Err(_)) | Err(_) => true,
        }
    }

    /// Invalidates the old owner before any lifecycle Supervisor request.
    pub(crate) async fn fence_space(&self, id: Id) -> Result<u64, HostingError> {
        if let Some(control_pool) = self.cp.control_pool() {
            return neha_record_sql::postgres::cluster::bump_fencing_token(&control_pool, id)
                .await
                .map_err(|error| {
                    HostingError::Host(neha_host::store::HostError::Invalid(error.to_string()))
                });
        }
        Ok(0)
    }

    /// Fences a Space and durably records the Worker cleanup it now requires.
    pub(crate) async fn fence_space_with_worker_cleanup(
        &self,
        id: Id,
        keep_data: bool,
    ) -> Result<u64, HostingError> {
        if let Some(control_pool) = self.cp.control_pool() {
            return neha_record_sql::postgres::cluster::bump_fencing_token_with_worker_cleanup(
                &control_pool,
                id,
                keep_data,
            )
            .await
            .map_err(|error| {
                HostingError::Host(neha_host::store::HostError::Invalid(error.to_string()))
            });
        }
        Ok(0)
    }

    /// Retries durable Worker cleanup intents left by any Host generation.
    pub(crate) async fn retry_pending_worker_cleanups(&self) -> Result<(), HostingError> {
        if !self.placement.hosts_spaces() {
            return Ok(());
        }
        let Some(pool) = self.cp.control_pool() else {
            return Ok(());
        };
        let rows = tokio::time::timeout(
            neha_host::types::BACKGROUND_STEP_TIMEOUT,
            sqlx::query_as::<_, (String, i64, bool, i64)>(
                "SELECT d.space_id::text, d.epoch, d.keep_data, d.current_epoch \
                 FROM neha_pending_worker_cleanups() AS d \
                 JOIN host_spaces hs ON hs.id = d.space_id::text \
                 WHERE hs.compute_pool = $1 \
                   AND ((hs.deleted_at IS NULL AND hs.status <> 'deleted') \
                        OR (hs.status = 'deleted' AND hs.deleted_at IS NOT NULL)) \
                 ORDER BY hs.created_at, hs.id",
            )
            .bind(self.compute_pool.as_str())
            .fetch_all(&pool),
        )
        .await
        .map_err(|_| {
            HostingError::Message("the pending Worker cleanup scan timed out".to_owned())
        })?;
        match rows {
            Ok(rows) => {
                for (space_id, epoch, keep_data, current_epoch) in rows {
                    let space_id: Id = space_id.parse().map_err(|error| {
                        HostingError::Message(format!(
                            "the pending Worker cleanup scan returned an invalid Space id: {error}"
                        ))
                    })?;
                    if epoch != current_epoch {
                        neha_record_sql::postgres::cluster::clear_worker_cleanup(
                            &pool,
                            space_id,
                            u64::try_from(epoch).unwrap_or(0),
                        )
                        .await
                        .map_err(|error| HostingError::Message(error.to_string()))?;
                        continue;
                    }
                    if let Err(error) = self
                        .stop_space_workers_at(
                            space_id,
                            keep_data,
                            u64::try_from(epoch).unwrap_or(0),
                        )
                        .await
                    {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.space.worker_cleanup_retry_failed",
                            space = %space_id,
                            epoch,
                            error = %error,
                            "a durable Worker cleanup remains pending"
                        );
                    }
                }
                return Ok(());
            }
            Err(error)
                if neha_record_sql::postgres::schema::is_cross_space_fallback_error(&error) => {}
            Err(error) => {
                return Err(HostingError::Message(format!(
                    "the pending Worker cleanup scan failed: {error}"
                )));
            }
        }
        // N-1 databases without the additive scan function keep the
        // per-Space lookup in this pool.
        let mut spaces = self.cp.spaces().all_spaces().await?;
        spaces.extend(self.cp.spaces().deleted_spaces().await?);
        // A pod only retries Worker cleanup for Spaces in its own compute
        // pool: another pool's Supervisor is not reachable from here.
        spaces.retain(|space| space.compute_pool == self.compute_pool);
        for space in spaces {
            let Some((epoch, keep_data)) =
                neha_record_sql::postgres::cluster::pending_worker_cleanup(&pool, space.id)
                    .await
                    .map_err(|error| HostingError::Message(error.to_string()))?
            else {
                continue;
            };
            if let Err(error) = self.stop_space_workers_at(space.id, keep_data, epoch).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.worker_cleanup_retry_failed",
                    space = %space.id,
                    epoch,
                    error = %error,
                    "a durable Worker cleanup remains pending"
                );
            }
        }
        Ok(())
    }

    /// Clears a durable cleanup only after its exact epoch succeeded.
    pub(crate) async fn confirm_worker_cleanup(&self, id: Id, epoch: u64) -> Result<(), String> {
        if let Some(pool) = self.cp.control_pool() {
            neha_record_sql::postgres::cluster::clear_worker_cleanup(&pool, id, epoch)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Selects a live Space Pod in one compute pool, preferring one that is
    /// not draining.
    pub(crate) async fn healthy_space_node(
        &self,
        compute_pool: &str,
    ) -> Result<String, HostingError> {
        let ClusterPool::Postgres(pool) = &self.cp.cluster_pool else {
            return Err(HostingError::Unavailable(
                "the Cluster has no Space membership".to_owned(),
            ));
        };
        let address: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT pod_addr FROM cluster_nodes \
             WHERE compute_pool = $1 AND pod_addr <> '' \
               AND last_heartbeat >= now() - interval '{} seconds' \
             ORDER BY draining ASC, pod_addr ASC LIMIT 1",
            neha::cluster::CLUSTER_LEASE_TTL_SECS,
        )))
        .bind(compute_pool)
        .fetch_optional(pool)
        .await
        .map_err(|error| {
            HostingError::Message(format!("the Space membership lookup failed: {error}"))
        })?;
        address.ok_or_else(|| {
            HostingError::Unavailable("no healthy Space Pod can stop Workers".to_owned())
        })
    }

    /// Runs one fenced-generation step, returning whether it owned this round.
    pub(crate) async fn cluster_node_round(
        self: &Arc<Self>,
        rejoin: &mut ClusterRejoin,
    ) -> Result<bool, HostingError> {
        let Some(node) = self.placement.cluster_node() else {
            return Ok(false);
        };
        if !node.is_fenced() {
            return Ok(false);
        }
        if !rejoin.fence_logged {
            rejoin.fence_logged = true;
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.fenced_unloading_spaces",
                pod_id = %node.pod_id(),
                "the Pod self-fenced and is unloading its Spaces"
            );
        }
        let unload = async {
            self.abort_all_background_wakes().await;
            let cleared = {
                let mut opening = self.opening.lock().await;
                opening.drain().map(|(_, cell)| cell).collect::<Vec<_>>()
            };
            let mut aborted_opens = Vec::new();
            for cell in cleared {
                if let Some(handle) = cell.fence_and_take_task() {
                    handle.abort();
                    aborted_opens.push(handle);
                }
            }
            if !aborted_opens.is_empty() {
                let joined = async {
                    for handle in aborted_opens {
                        let _ = handle.await;
                    }
                };
                let _ = tokio::time::timeout(Duration::from_secs(2), joined).await;
            }
            let spaces = self.spaces.read().await.keys().copied().collect::<Vec<_>>();
            for id in &spaces {
                if let Some(runtime) = self.spaces.read().await.get(id) {
                    runtime.close();
                }
            }
            // Unload every Space concurrently within the same budget: each
            // Space bounds its own fenced socket wait, so a multi-Space Pod
            // must not serialize them into the fatal timeout.
            let mut unloads = tokio::task::JoinSet::new();
            for id in spaces {
                while unloads.len() >= DRAIN_CONCURRENCY {
                    let _ = unloads.join_next().await;
                }
                let hosting = Arc::clone(self);
                unloads.spawn(async move {
                    let _ = hosting.unload_runtime(id, false, false, None).await;
                });
            }
            while unloads.join_next().await.is_some() {}
        };
        if tokio::time::timeout(FENCED_UNLOAD_TIMEOUT, unload)
            .await
            .is_err()
        {
            self.mark_internal_fatal("hosting.fenced_unload_timeout");
            return Err(HostingError::Message(
                "the fenced Space unload did not finish within its budget".to_owned(),
            ));
        }
        if self.cp.is_shutting_down() || node.is_draining() {
            return Ok(true);
        }
        if !self.spaces.read().await.is_empty() {
            return Ok(true);
        }
        if !rejoin.ready(tokio::time::Instant::now()) {
            return Ok(true);
        }
        let Some(heartbeat_pool) = self.placement.heartbeat_pool() else {
            return Ok(true);
        };
        let Some(pod_addr) = self.placement.pod_addr().map(str::to_owned) else {
            return Ok(true);
        };
        match neha_record_sql::postgres::cluster::ClusterNode::start(
            heartbeat_pool,
            pod_addr,
            &self.compute_pool,
        )
        .await
        {
            Ok(next) => {
                let old_pod_id = node.pod_id();
                let new_pod_id = next.pod_id();
                // A shutdown or drain that began while the registration
                // awaited must not publish a new identity after the Pod's
                // last drain snapshot; persist its draining marker and
                // stop its heartbeat/watchdog tasks instead.
                if self.pod_is_draining() {
                    match tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, next.drain()).await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            tracing::warn!(
                                target: "neha::cluster",
                                event = "cluster.rejoin_drain_failed",
                                pod_id = %new_pod_id,
                                error = %error,
                                "the rejected rejoining Pod could not be marked draining"
                            );
                        }
                        Err(_) => {
                            tracing::warn!(
                                target: "neha::cluster",
                                event = "cluster.rejoin_drain_failed",
                                pod_id = %new_pod_id,
                                "marking the rejected rejoining Pod draining timed out"
                            );
                        }
                    }
                    drop(next);
                    tracing::info!(
                        target: "neha::cluster",
                        event = "cluster.rejoin_refused",
                        old_pod_id = %old_pod_id,
                        new_pod_id = %new_pod_id,
                        "shutdown or drain began while the fenced Pod was rejoining"
                    );
                    return Ok(true);
                }
                self.placement.replace_cluster_node(next);
                rejoin.record_success();
                // Re-check after the swap to close the race with a shutdown
                // that began between the check above and the replacement.
                if self.pod_is_draining()
                    && let Some(current) = self.placement.cluster_node()
                {
                    let _ = tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, current.drain()).await;
                }
                tracing::info!(
                    target: "neha::cluster",
                    event = "cluster.rejoin_succeeded",
                    old_pod_id = %old_pod_id,
                    new_pod_id = %new_pod_id,
                    "the fenced Pod rejoined under a new identity"
                );
            }
            Err(error) => {
                rejoin.record_failure(node.pod_id());
                if rejoin.should_log_failure() {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.rejoin_failed",
                        old_pod_id = %node.pod_id(),
                        attempts = rejoin.failures,
                        error = %error,
                        "the fenced Pod could not rejoin yet"
                    );
                }
            }
        }
        Ok(true)
    }

    /// Scans due wakeups once and activates cold Spaces without a Gateway.
    ///
    /// Returns whether this round reached the Cluster directory drift check.
    pub(crate) async fn wake_round(self: &Arc<Self>) -> Result<bool, HostingError> {
        if !self.placement.is_cluster() || self.pod_is_draining() {
            return Ok(false);
        }
        let Some(pool) = self.cp.control_pool() else {
            return Ok(false);
        };
        // Probe once per compute pool before opening the scanner transaction:
        // a missing function (N-1 schema) or denied EXECUTE inside that
        // transaction would abort it and make the fallback fail with 25P02.
        let fast_path = self.wake_scan_fast_path_available(&pool).await?;
        let candidates = if fast_path {
            Vec::new()
        } else {
            tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, self.cp.spaces().all_spaces())
                .await
                .map_err(|_| HostingError::Message("the Space scan timed out".to_owned()))??
                .into_iter()
                .filter(|space| {
                    space.compute_pool == self.compute_pool
                        && space.deleted_at.is_none()
                        && space.status == SpaceStatus::Active
                })
                .map(|space| space.id)
                .collect::<Vec<_>>()
        };
        let Some(mut scanner) = tokio::time::timeout(
            BACKGROUND_STEP_TIMEOUT,
            neha_record_sql::postgres::cluster::try_wake_scanner_lock(&pool, &self.compute_pool),
        )
        .await
        .map_err(|_| HostingError::Message("the wakeup scanner lock timed out".to_owned()))?
        .map_err(|error| {
            HostingError::Message(format!("the wakeup scanner lock failed: {error}"))
        })?
        else {
            return Ok(false);
        };
        let mut due = if fast_path {
            let rows = tokio::time::timeout(
                BACKGROUND_STEP_TIMEOUT,
                sqlx::query_scalar::<_, String>(
                    "SELECT d.space_id::text \
                     FROM neha_due_wakeups($1) AS d \
                     JOIN host_spaces hs ON hs.id = d.space_id::text \
                     WHERE hs.compute_pool = $2 \
                       AND hs.status = 'active' \
                       AND hs.deleted_at IS NULL \
                     ORDER BY hs.created_at, hs.id",
                )
                .bind(i32::try_from(neha::cluster::CLUSTER_LEASE_TTL_SECS).unwrap_or(i32::MAX))
                .bind(self.compute_pool.as_str())
                .fetch_all(&mut *scanner),
            )
            .await
            .map_err(|_| HostingError::Message("the wakeup scan timed out".to_owned()))?;
            match rows {
                Ok(rows) => rows
                    .into_iter()
                    .map(|text| {
                        text.parse::<Id>().map_err(|error| {
                            HostingError::Message(format!(
                                "the wakeup scan returned an invalid Space id: {error}"
                            ))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                Err(error)
                    if neha_record_sql::postgres::schema::is_cross_space_fallback_error(&error) =>
                {
                    // The schema changed after the probe; roll back instead of
                    // continuing in an aborted transaction so the next round
                    // takes the per-Space fallback cleanly.
                    let _ = scanner.rollback().await;
                    *self
                        .placement
                        .cluster_handle()
                        .wake_scan_fast_path
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(false);
                    return Err(HostingError::Message(format!(
                        "the wakeup scan fell back to the per-Space path: {error}"
                    )));
                }
                Err(error) => {
                    return Err(HostingError::Message(format!(
                        "the wakeup scan failed: {error}"
                    )));
                }
            }
        } else {
            tokio::time::timeout(
                BACKGROUND_STEP_TIMEOUT,
                neha_record_sql::postgres::cluster::due_wakeups_in(&mut scanner, &candidates),
            )
            .await
            .map_err(|_| HostingError::Message("the wakeup scan timed out".to_owned()))?
            .map_err(|error| HostingError::Message(error.to_string()))?
        };
        tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, scanner.commit())
            .await
            .map_err(|_| HostingError::Message("the wakeup scan commit timed out".to_owned()))?
            .map_err(|error| HostingError::Message(format!("the wakeup scan failed: {error}")))?;
        {
            let cursor = *self
                .placement
                .cluster_handle()
                .wake_cursor
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(after) = cursor {
                let len = due.len();
                if let Some(position) = due.iter().position(|id| *id == after) {
                    due.rotate_left((position + 1) % len);
                }
            }
        }
        let current_pod_id = self
            .placement
            .cluster_node()
            .map(|node| node.pod_id().to_string())
            .unwrap_or_default();
        let mut wakes = self.background_wakes.lock().await;
        let mut aborted = Vec::new();
        for key in wakes.keys().copied().collect::<Vec<_>>() {
            let Some((pod_id, task)) = wakes.remove(&key) else {
                continue;
            };
            if task.is_finished() {
                continue;
            }
            if pod_id != current_pod_id {
                task.abort();
                aborted.push(task);
            } else {
                wakes.insert(key, (pod_id, task));
            }
        }
        let mut last_spawned = None;
        for id in due {
            if wakes.len() >= MAX_CONCURRENT_WAKES {
                break;
            }
            if wakes.contains_key(&id) {
                continue;
            }
            let hosting = Arc::clone(self);
            let task = tokio::spawn(async move {
                match tokio::time::timeout(WAKE_ACTIVATION_TIMEOUT, hosting.wake_space(id)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.wake_failed",
                        space = %id,
                        error = %error,
                        "the due Space could not be woken; its deadline remains pending"
                    ),
                    Err(_) => tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.wake_timeout",
                        space = %id,
                        "the due Space wake exceeded its activation budget; \
                         its deadline remains pending"
                    ),
                }
            });
            wakes.insert(id, (current_pod_id.clone(), task));
            last_spawned = Some(id);
        }
        drop(wakes);
        if let Some(last) = last_spawned {
            *self
                .placement
                .cluster_handle()
                .wake_cursor
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(last);
        }
        for handle in aborted {
            let _ = handle.await;
        }
        Ok(true)
    }

    /// Probes whether this runtime role can call `neha_due_wakeups` in the
    /// active schema, caching the answer per deployment compute pool.
    async fn wake_scan_fast_path_available(
        &self,
        pool: &sqlx::PgPool,
    ) -> Result<bool, HostingError> {
        if let Some(available) = *self
            .placement
            .cluster_handle()
            .wake_scan_fast_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
        {
            return Ok(available);
        }
        let available = tokio::time::timeout(
            BACKGROUND_STEP_TIMEOUT,
            neha_record_sql::postgres::schema::cross_space_function_available(
                pool,
                neha_record_sql::postgres::schema::DUE_WAKEUPS_FUNCTION,
            ),
        )
        .await
        .map_err(|_| HostingError::Message("the wakeup scan probe timed out".to_owned()))?
        .map_err(|error| HostingError::Message(format!("the wakeup scan probe failed: {error}")))?;
        *self
            .placement
            .cluster_handle()
            .wake_scan_fast_path
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(available);
        Ok(available)
    }

    /// Waits for the Cluster task and persists the final draining marker.
    pub(crate) async fn finish_cluster_task(&self, mut task: tokio::task::JoinHandle<()>) {
        if !task.is_finished()
            && tokio::time::timeout(CLUSTER_TASK_GRACE, &mut task)
                .await
                .is_err()
        {
            task.abort();
            if !task.is_finished() {
                let _ = task.await;
            }
        }
        // A rejoin that published a fresh identity just before the task
        // stopped may not have reached its own drain; repeat the idempotent
        // draining marker for the active generation.
        if let Some(node) = self.placement.cluster_node()
            && !node.is_draining()
        {
            let _ = tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, node.drain()).await;
        }
    }

    /// Persists this Pod's draining marker when it owns a membership row.
    pub(crate) async fn drain_cluster_node_marker(&self) {
        if let Some(node) = self.placement.cluster_node()
            && let Err(error) = node.drain().await
        {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_failed",
                error = %error,
                "the Pod could not persist its draining marker"
            );
        }
    }

    /// Stops this Pod's heartbeat and removes its membership row after every
    /// Space has unloaded.
    pub(crate) async fn leave_cluster_node(&self) {
        let Some(node) = self.placement.cluster_node() else {
            return;
        };
        if node.is_fenced() {
            return;
        }
        if let Err(error) = node.leave().await {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.leave_failed",
                error = %error,
                "the Pod could not remove its cluster membership row on shutdown"
            );
        }
    }

    /// Removes every artifact of a `creating` Space whose import or bootstrap
    /// did not complete, choosing the PostgreSQL or SQLite shape.
    pub(in crate::runtime) async fn cleanup_creating_space_artifacts(&self, space_id: Id) -> bool {
        let mut cleaned = true;
        if let ClusterPool::Postgres(pool) = &self.cp.cluster_pool {
            if let Err(error) =
                neha_space::transfer::cleanup_postgres_space_rows(pool, space_id).await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.import.row_cleanup_failed",
                    space = %space_id,
                    error = %error,
                    "a creating Space's database rows could not be removed"
                );
                cleaned = false;
            }
            if let Storage::S3(base) = &self.cp.storage
                && let Err(error) = neha_blob::blobs::purge_s3_space(base, space_id).await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.import.blob_cleanup_failed",
                    space = %space_id,
                    error_kind = error.kind(),
                    "a creating Space's File store objects could not be purged"
                );
                cleaned = false;
            }
        } else {
            self.cleanup_sqlite_creating_space_contents(space_id);
        }
        if self.remove_space_directory(space_id).await.is_err() {
            cleaned = false;
        }
        cleaned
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
        if let ClusterPool::Postgres(pool) = &hosting.cp.cluster_pool {
            let storage = hosting.cp.storage.for_space(space_id);
            let blobs_dir = self.space_path.join("blobs");
            let blobs = neha_blob::blobs::Blobs::open(&blobs_dir, &storage).map_err(|error| {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.import.blobs_open_failed",
                    space = %space_id,
                    error_kind = error.kind(),
                    "the imported Space's File store could not be opened"
                );
                ImportError::internal()
            })?;
            return neha_space::transfer::import_postgres_archive(
                pool,
                &blobs,
                archive,
                space_id,
                owner_subject,
                owner_display_name,
            )
            .await
            .map(|_| ())
            .map_err(transfer_import_error);
        }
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

/// Resolves the deployment database and Cluster state at startup.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_backend(
    database_plan: &neha_space::DatabasePlan,
    deployment: neha_space::config::DeploymentMode,
    role: Role,
    config: &Config,
    pool_config: &ComputePoolConfig,
    hosts_spaces: bool,
    addr: SocketAddr,
    #[cfg(any(test, feature = "test-support"))] fast_sqlite_for_test: bool,
) -> Result<OpenedBackend, HostingError> {
    let database = crate::postgres::startup_database_with_plan(database_plan, deployment)
        .await
        .map_err(|error| HostingError::Message(error.to_string()))?;
    let mut cluster_node = None;
    let mut cluster_pool = ClusterPool::Local;
    let (store, space_backend): (HostStore, Arc<dyn SpaceBackend>) = match database {
        neha_record_sql::postgres::Database::Postgres(pools) => {
            if hosts_spaces {
                cluster_node = Some(
                    neha_record_sql::postgres::cluster::ClusterNode::start(
                        (*pools.heartbeat).clone(),
                        addr.to_string(),
                        &pool_config.compute_pool,
                    )
                    .await
                    .map_err(|error| HostingError::Message(error.to_string()))?,
                );
            }
            cluster_pool = ClusterPool::Postgres((*pools.business).clone());
            let store = HostStore::open_postgres_with_control(
                (*pools.business).clone(),
                (*pools.control).clone(),
            )
            .await?;
            let space_backend: Arc<dyn SpaceBackend> = Arc::new(
                neha_space::space_backend::postgres::PgSpaceBackend::new(
                    (*pools.business).clone(),
                    (*pools.control).clone(),
                )
                .with_clock(Arc::new(neha_space::clock::SystemClock)),
            );
            (store, space_backend)
        }
        neha_record_sql::postgres::Database::Sqlite => {
            #[cfg(any(test, feature = "test-support"))]
            let store = if fast_sqlite_for_test {
                HostStore::open_fast_for_test(&config.root).await?
            } else {
                HostStore::open(&config.root).await?
            };
            #[cfg(not(any(test, feature = "test-support")))]
            let store = HostStore::open(&config.root).await?;
            let space_backend: Arc<dyn SpaceBackend> =
                Arc::new(SqliteSpaceBackend::new(config.root.join("spaces")));
            (store, space_backend)
        }
    };
    let auth_state = match &cluster_pool {
        ClusterPool::Postgres(pool) => auth_state::postgres(pool.clone()),
        ClusterPool::Local => auth_state::local(),
    };
    let placement = if deployment.is_cluster() {
        SpacePlacement::cluster(role, cluster_node)
    } else if let Some(node) = cluster_node {
        SpacePlacement::in_process_with_node(node)
    } else {
        SpacePlacement::in_process()
    };
    Ok(OpenedBackend {
        store,
        space_backend,
        auth_state,
        placement,
        cluster_pool,
    })
}
