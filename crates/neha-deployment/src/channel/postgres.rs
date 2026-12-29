//! PostgreSQL cross-Space channel reconciliation and Owner routing.

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha_host::control_plane::ClusterPool;
use neha_space::channel::offline::OfflineBackend;
use neha_space::home::Home;

use super::*;
use crate::runtime::control::Owner;

/// One row of the additive cross-Space candidate scan.
type CrossSpaceCandidateRow = (
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    Option<i64>,
    i64,
    Vec<String>,
    i64,
);

impl Manager {
    /// Reconciles every active connection in this compute pool from one
    /// cross-Space candidate query and opens a Space transaction only for the
    /// connections this Pod must resume or start.
    async fn reconcile_cross_space(
        &mut self,
        hosting: &Arc<DeploymentRuntime>,
        pool: &sqlx::PgPool,
    ) -> Result<bool, HostingError> {
        let rows = tokio::time::timeout(
            neha_host::types::BACKGROUND_STEP_TIMEOUT,
            sqlx::query_as::<_, CrossSpaceCandidateRow>(
                "SELECT c.space_id::text, c.connection_id::text, c.status, c.paused_until, \
                        c.poller_pod_id, c.poller_lease_until, c.token_generation, \
                        (SELECT COALESCE(array_agg(pod_id::text ORDER BY pod_id), ARRAY[]::text[]) \
                         FROM cluster_nodes \
                         WHERE compute_pool = $1 \
                           AND last_heartbeat >= now() - make_interval(secs => $2) \
                           AND NOT draining AND pod_addr <> '') AS pods, \
                        (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT AS db_now \
                 FROM neha_channel_poll_candidates() AS c \
                 JOIN host_spaces hs ON hs.id = c.space_id::text \
                 WHERE hs.compute_pool = $1 \
                   AND hs.status = 'active' \
                   AND hs.deleted_at IS NULL \
                 ORDER BY hs.created_at, hs.id, c.connection_id",
            )
            .bind(hosting.compute_pool.as_str())
            .bind(i32::try_from(CLUSTER_LEASE_TTL_SECS).unwrap_or(i32::MAX))
            .fetch_all(pool),
        )
        .await
        .map_err(|_| HostingError::Message("the channel candidate scan timed out".to_owned()))?;
        let candidates = match rows {
            Ok(rows) => rows,
            Err(error)
                if neha_record_sql::postgres::schema::is_cross_space_fallback_error(&error) =>
            {
                return Ok(false);
            }
            Err(error) => {
                return Err(HostingError::Message(format!(
                    "the channel candidate scan failed: {error}"
                )));
            }
        };
        self.cross_space_scan = Some(true);
        // A task that lost its lease or finished its work must not keep the
        // key occupied; the next pass decides whether to start a new one.
        self.tasks.retain(|_, task| !task.task.is_finished());
        let pod_id = pod_id(hosting);
        let mut desired: HashMap<(Id, Id), DesiredPoll> = HashMap::new();
        let mut unresolved: HashSet<Id> = HashSet::new();
        let mut preserved: HashSet<(Id, Id)> = HashSet::new();
        for (
            space_text,
            connection_text,
            status,
            paused_until,
            poller_pod_id,
            poller_lease_until,
            token_generation,
            pods,
            db_now,
        ) in candidates
        {
            let Ok(space) = space_text.parse::<Id>() else {
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.connections_unreadable",
                    "the channel candidate scan returned an invalid Space id"
                );
                continue;
            };
            let Ok(connection) = connection_text.parse::<Id>() else {
                unresolved.insert(space);
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.connections_unreadable",
                    space = %space,
                    "the channel candidate scan returned an invalid connection id"
                );
                continue;
            };
            let now = db_now;
            if !pollable(&status, paused_until, now) {
                continue;
            }
            if !this_pod_polls_lease(
                &pod_id,
                &pods,
                connection,
                poller_pod_id.as_deref(),
                poller_lease_until,
                Some(now),
            ) {
                continue;
            }
            if status == STATUS_PAUSED {
                let Some(offline) = self
                    .offline_space_for(hosting, space, &mut unresolved)
                    .await
                else {
                    continue;
                };
                match tokio::time::timeout(
                    neha_host::types::BACKGROUND_STEP_TIMEOUT,
                    offline.resume_inbound(connection, token_generation, now),
                )
                .await
                {
                    Ok(Ok(true)) => {}
                    Ok(Ok(false)) => continue,
                    Ok(Err(error)) => {
                        tracing::warn!(
                            target: "neha::channel",
                            event = "channel.manager.status_write_failed",
                            space = %space,
                            connection = %connection,
                            error = %error,
                            "a paused channel connection could not resume"
                        );
                        continue;
                    }
                    Err(_) => {
                        tracing::warn!(
                            target: "neha::channel",
                            event = "channel.manager.status_write_failed",
                            space = %space,
                            connection = %connection,
                            "resuming a paused channel connection timed out"
                        );
                        continue;
                    }
                }
            }
            // An already-running poll task whose token generation and Pod
            // identity still match the row needs no Space transaction or
            // fresh secret read: its token is unchanged.
            if self
                .tasks
                .get(&(space, connection))
                .is_some_and(|task| poll_task_matches(task, token_generation, &pod_id))
            {
                preserved.insert((space, connection));
                continue;
            }
            let Some(offline) = self
                .offline_space_for(hosting, space, &mut unresolved)
                .await
            else {
                continue;
            };
            let row = match tokio::time::timeout(
                neha_host::types::BACKGROUND_STEP_TIMEOUT,
                offline.connection(connection),
            )
            .await
            {
                Ok(Ok(Some(row))) => row,
                Ok(Ok(None)) => continue,
                Ok(Err(error)) => {
                    unresolved.insert(space);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.connections_unreadable",
                        space = %space,
                        connection = %connection,
                        error = %error,
                        "a Space's channel connection could not be read"
                    );
                    continue;
                }
                Err(_) => {
                    unresolved.insert(space);
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.connections_unreadable",
                        space = %space,
                        connection = %connection,
                        "reading a Space's channel connection timed out"
                    );
                    continue;
                }
            };
            let Some(kind) = ChannelKind::parse(&row.channel_kind) else {
                continue;
            };
            if !kind_enabled(hosting, kind) {
                continue;
            }
            match tokio::time::timeout(
                neha_host::types::BACKGROUND_STEP_TIMEOUT,
                offline.secret(&secret_name_for(kind.as_str(), connection)),
            )
            .await
            {
                Ok(Ok(Some(token))) if !token.trim().is_empty() => {
                    desired.insert(
                        (space, connection),
                        DesiredPoll {
                            kind,
                            generation: row.token_generation,
                            pod_id: pod_id.clone(),
                            external_user_id: row.external_user_id,
                            base_url: row.base_url,
                            token,
                            cursor: row.sync_cursor,
                            offline: Arc::clone(&offline),
                        },
                    );
                }
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    if self
                        .tasks
                        .get(&(space, connection))
                        .is_some_and(|task| poll_task_matches(task, row.token_generation, &pod_id))
                    {
                        preserved.insert((space, connection));
                    }
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.token_unreadable",
                        space = %space,
                        connection = %connection,
                        error_kind = neha_space::channel::service::secret_error_kind(&error),
                        "a channel token could not be opened; the connection waits for a re-scan"
                    );
                }
                Err(_) => {
                    if self
                        .tasks
                        .get(&(space, connection))
                        .is_some_and(|task| poll_task_matches(task, row.token_generation, &pod_id))
                    {
                        preserved.insert((space, connection));
                    }
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.token_unreadable",
                        space = %space,
                        connection = %connection,
                        "reading a channel token timed out; the connection waits for a re-scan"
                    );
                }
            }
        }
        self.finish_reconcile(hosting, &unresolved, &preserved, desired)
            .await;
        // Keep only Spaces this Pod actually holds poll tasks for.
        let task_spaces: HashSet<Id> = self.tasks.keys().map(|(space, _)| *space).collect();
        self.offline.retain(|space, _| task_spaces.contains(space));
        Ok(true)
    }

    /// Returns one Space's offline Record for this pass, remembering a Space
    /// that could not be opened so its existing poll tasks stay unresolved.
    async fn offline_space_for(
        &mut self,
        hosting: &Arc<DeploymentRuntime>,
        space: Id,
        unresolved: &mut HashSet<Id>,
    ) -> Option<Arc<OfflineSpace>> {
        if unresolved.contains(&space) {
            return None;
        }
        match tokio::time::timeout(
            neha_host::types::BACKGROUND_STEP_TIMEOUT,
            self.offline_space(hosting, space),
        )
        .await
        {
            Ok(Some(offline)) => Some(offline),
            Ok(None) => {
                unresolved.insert(space);
                None
            }
            Err(_) => {
                unresolved.insert(space);
                tracing::warn!(
                    target: "neha::channel",
                    event = "channel.manager.space_open_failed",
                    space = %space,
                    "opening a Space's channel state timed out"
                );
                None
            }
        }
    }

    /// Releases every lease this Pod holds through the additive cross-Space scan.
    pub(super) async fn release_poller_leases_via_scan(
        &mut self,
        hosting: &Arc<DeploymentRuntime>,
        pod_id: &str,
    ) -> bool {
        if self.cross_space_scan != Some(false)
            && let Some(pool) = hosting.cp.control_pool()
        {
            let query = tokio::time::timeout(
                neha_host::types::BACKGROUND_STEP_TIMEOUT,
                sqlx::query_as::<_, (String, String, i64)>(
                    "SELECT c.space_id::text, c.connection_id::text, c.token_generation \
                     FROM neha_channel_poll_candidates() AS c \
                     JOIN host_spaces hs ON hs.id = c.space_id::text \
                     WHERE hs.compute_pool = $1 \
                       AND hs.status = 'active' \
                       AND hs.deleted_at IS NULL \
                       AND c.poller_pod_id = $2 \
                     ORDER BY hs.created_at, hs.id, c.connection_id",
                )
                .bind(hosting.compute_pool.as_str())
                .bind(pod_id)
                .fetch_all(&pool),
            )
            .await;
            match query {
                Ok(Ok(rows)) => {
                    self.cross_space_scan = Some(true);
                    let mut by_space: Vec<(Id, Vec<(Id, i64)>)> = Vec::new();
                    for (space_text, connection_text, generation) in rows {
                        let Ok(space) = space_text.parse::<Id>() else {
                            continue;
                        };
                        let Ok(connection) = connection_text.parse::<Id>() else {
                            continue;
                        };
                        if let Some((_, connections)) =
                            by_space.iter_mut().find(|(id, _)| *id == space)
                        {
                            connections.push((connection, generation));
                        } else {
                            by_space.push((space, vec![(connection, generation)]));
                        }
                    }
                    for (space, connections) in by_space {
                        let Some(offline) = self.offline_space(hosting, space).await else {
                            continue;
                        };
                        for (connection, generation) in connections {
                            match tokio::time::timeout(
                                neha_host::types::BACKGROUND_STEP_TIMEOUT,
                                offline.release_poll(connection, pod_id, generation),
                            )
                            .await
                            {
                                Ok(Ok(_)) => {}
                                Ok(Err(error)) => {
                                    tracing::warn!(
                                        target: "neha::channel",
                                        event = "channel.manager.lease_release_failed",
                                        space = %space,
                                        connection = %connection,
                                        error = %error,
                                        "a draining Pod could not release a channel lease"
                                    );
                                }
                                Err(_) => {
                                    tracing::warn!(
                                        target: "neha::channel",
                                        event = "channel.manager.lease_release_failed",
                                        space = %space,
                                        connection = %connection,
                                        "releasing a draining Pod's channel lease timed out"
                                    );
                                }
                            }
                        }
                    }
                    return true;
                }
                Ok(Err(error))
                    if neha_record_sql::postgres::schema::is_cross_space_fallback_error(&error) =>
                {
                    self.cross_space_scan = Some(false);
                }
                Ok(Err(error)) => {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.lease_release_failed",
                        error = %error,
                        "a draining Pod could not read its channel leases"
                    );
                }
                Err(_) => {
                    tracing::warn!(
                        target: "neha::channel",
                        event = "channel.manager.lease_release_failed",
                        "reading a draining Pod's channel leases timed out"
                    );
                }
            }
        }
        false
    }

    /// Runs the additive cross-Space scan when this database schema supports it.
    pub(super) async fn try_reconcile_cross_space(
        &mut self,
        hosting: &Arc<DeploymentRuntime>,
    ) -> Result<bool, HostingError> {
        if self.cross_space_scan == Some(false) {
            return Ok(false);
        }
        let Some(pool) = hosting.cp.control_pool() else {
            return Ok(false);
        };
        match self.reconcile_cross_space(hosting, &pool).await {
            Ok(true) => Ok(true),
            Ok(false) => {
                self.cross_space_scan = Some(false);
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }
}

impl DeploymentRuntime {
    /// Forwards one message to the Owner Pod, retrying once after a `421`.
    async fn forward_channel_inbound(
        self: &Arc<Self>,
        address: &str,
        space: Id,
        inbound: &ChannelInbound,
    ) -> Result<(), HostingError> {
        let mut address = address.to_owned();
        let mut retried = false;
        loop {
            match self.post_channel_inbound(&address, space, inbound).await {
                Ok(()) => return Ok(()),
                Err(HostingError::OwnerMoved) if !retried => {
                    retried = true;
                    match self.owner(space).await? {
                        Owner::Remote { address: next, .. } => {
                            address = next;
                            continue;
                        }
                        Owner::Local { .. } | Owner::Cold { .. } => {
                            return Box::pin(
                                self.deliver_channel_inbound_local(space, inbound.clone()),
                            )
                            .await;
                        }
                        Owner::Unavailable => {
                            return Err(HostingError::Unavailable(
                                "the Space Owner is unavailable".to_owned(),
                            ));
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Posts one message to a Space Owner Pod over the signed internal route.
    async fn post_channel_inbound(
        self: &Arc<Self>,
        address: &str,
        space: Id,
        inbound: &ChannelInbound,
    ) -> Result<(), HostingError> {
        let path = format!("/internal/spaces/{space}/channel-inbound");
        let url = reqwest::Url::parse(&format!("http://{address}{path}"))
            .map_err(|error| HostingError::Message(format!("the Owner Pod address: {error}")))?;
        let host = url
            .host_str()
            .map(|host| match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            })
            .ok_or_else(|| HostingError::Message("the Owner Pod URL has no host".to_owned()))?;
        let uri = path.parse::<axum::http::Uri>().map_err(|error| {
            HostingError::Message(format!("the Owner Pod channel path: {error}"))
        })?;
        let signature = self
            .cp
            .proxy
            .sign_internal(&axum::http::Method::POST, &uri, &host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        // The Owner may download media or wake a cold Space while handling the
        // request; a short timeout would make the sender retry a delivery that
        // is still running.
        let sent = tokio::time::timeout(
            INBOUND_DELIVERY_TIMEOUT,
            self.cp
                .mail_http
                .post(url)
                .header("host", host)
                .header(neha::cluster::GATEWAY_SIGNATURE_HEADER, signature)
                .json(inbound)
                .timeout(Duration::from_secs(110))
                .send(),
        )
        .await
        .map_err(|_| HostingError::ChannelUnknown)?;
        let response = match sent {
            Ok(response) => response,
            // A connect failure never reached the Owner; anything later may
            // have committed before the reply was lost.
            Err(error) if error.is_connect() => {
                return Err(HostingError::Unavailable(format!(
                    "the Owner Pod channel request could not connect: {error}"
                )));
            }
            Err(_) => return Err(HostingError::ChannelUnknown),
        };
        if response.status().is_success() {
            Ok(())
        } else if response.status() == axum::http::StatusCode::MISDIRECTED_REQUEST {
            Err(HostingError::OwnerMoved)
        } else if matches!(
            response.status(),
            axum::http::StatusCode::BAD_REQUEST | axum::http::StatusCode::NOT_FOUND
        ) {
            Err(HostingError::ChannelRejected(format!(
                "the Owner Pod refused the message with {}",
                response.status()
            )))
        } else {
            Err(HostingError::Unavailable(format!(
                "the Owner Pod channel request returned {}",
                response.status()
            )))
        }
    }

    /// Routes one inbound message when the Space Owner is another Pod.
    pub(super) async fn route_inbound(
        self: &Arc<Self>,
        space: Id,
        inbound: ChannelInbound,
    ) -> Result<(), HostingError> {
        if self.cp.cluster_pool.is_configured() {
            return match self.owner(space).await? {
                Owner::Local { .. } | Owner::Cold { .. } => {
                    self.deliver_channel_inbound_local(space, inbound).await
                }
                Owner::Remote { address, .. } => {
                    Box::pin(self.forward_channel_inbound(&address, space, &inbound)).await
                }
                Owner::Unavailable => Err(HostingError::Unavailable(
                    "the Space Owner is unavailable".to_owned(),
                )),
            };
        }
        self.deliver_channel_inbound_local(space, inbound).await
    }

    /// Forwards one inbound message after this Pod lost the Space Owner race.
    pub(super) async fn forward_to_remote_owner(
        self: &Arc<Self>,
        space: Id,
        inbound: &ChannelInbound,
    ) -> Result<bool, HostingError> {
        if self.cp.cluster_pool.is_configured()
            && let Ok(pool) = self.required_space_compute_pool(space).await
            && self.compute_pool_is_local(&pool)
            && let Owner::Remote { address, .. } = self.owner(space).await?
        {
            Box::pin(self.forward_channel_inbound(&address, space, inbound)).await?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Returns the offline backend for one Space, from the deployment's pools.
    pub(super) async fn offline_backend(&self, space: Id) -> Result<OfflineBackend, String> {
        if let ClusterPool::Postgres(pool) = &self.cp.cluster_pool {
            // A PostgreSQL Space keeps every channel row and every sealed
            // secret in the shared pools, so the offline handle needs no home
            // directory. Resolving one would make a stateless Host Pod write
            // to its disk (and fail on a read-only root) just to revoke a
            // credential.
            return Ok(OfflineBackend::Postgres {
                pool: pool.clone(),
                space,
            });
        }
        let home = Home::resolve(self.space_path(space)).map_err(|error| error.to_string())?;
        Ok(OfflineBackend::Sqlite { home, space })
    }
}

/// Returns the Pod ids that currently own Cluster Spaces, and the database
/// clock their poller leases are judged by.
///
/// The election key is the `pod_id` UUID text, the exact domain [`pod_id`]
/// writes onto a claimed connection; a `pod_addr` (`IP:port`) could never match
/// it. The database clock is returned so lease expiry is never decided with a
/// Pod's local clock.
pub(super) async fn cluster_pods(hosting: &Arc<DeploymentRuntime>) -> (Vec<String>, Option<i64>) {
    let Some(pool) = hosting.cp.control_pool() else {
        return (Vec::new(), None);
    };
    // One statement returns both the elected Pods and the database clock, so
    // a reconcile pass opens one control-pool connection instead of two.
    let row: Option<(Vec<String>, i64)> = tokio::time::timeout(
        neha_host::types::BACKGROUND_STEP_TIMEOUT,
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT COALESCE( \
                 (SELECT array_agg(pod_id::text ORDER BY pod_id) FROM cluster_nodes \
                   WHERE compute_pool = $1 \
                     AND last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds' \
                     AND NOT draining AND pod_addr <> ''), \
                 ARRAY[]::text[]) AS pods, \
                 (EXTRACT(EPOCH FROM now()) * 1000000)::BIGINT AS now"
        )))
        .bind(hosting.compute_pool.as_str())
        .fetch_one(&pool),
    )
    .await
    .ok()
    .and_then(Result::ok);
    match row {
        Some((pods, now)) => (pods, Some(now)),
        None => (Vec::new(), None),
    }
}
