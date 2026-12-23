//! PostgreSQL-backed Cluster membership and placement reads.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::compute_pool::DEFAULT_COMPUTE_POOL;
use neha::id::Id;
use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgRow};
use uuid::Uuid;

use crate::config::GatewayDatabaseConfig;
use crate::directory::{ClusterDirectory, ClusterNode, DirectoryError, SpacePlacement};

/// How long a Gateway routing query may run before the client abandons it.
///
/// A half-open TCP connection to PostgreSQL never produces a server-side
/// `statement_timeout` error, so every routing query is also bounded on the
/// client side and can never hold the refresh lock indefinitely.
const GATEWAY_QUERY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the pool waits for a connection before failing a query.
const GATEWAY_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an idle Gateway connection remains pooled.
const GATEWAY_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a pooled Gateway connection may live.
const GATEWAY_MAX_LIFETIME: Duration = Duration::from_secs(600);

/// Public traffic may only reach active, non-deleted Spaces. When Host schema
/// 19 is expanded, Spaces with an explicit `custom_host` stop serving their
/// built-in subdomain so only one origin is active.
const SPACE_ROUTING_BY_ADDRESS_V19: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, s.compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.address = $1 AND s.custom_host IS NULL \
       AND s.deleted_at IS NULL AND s.status = 'active'";

/// Public custom-domain lookup backed by the partial unique index
/// `host_spaces_custom_host`.
const SPACE_ROUTING_BY_CUSTOM_HOST: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, s.compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.custom_host = $1 AND s.deleted_at IS NULL AND s.status = 'active'";

/// Custom-domain lookup when `host_spaces.custom_host` is present without `compute_pool`.
const SPACE_ROUTING_BY_CUSTOM_HOST_LEGACY_POOL: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, 'default' AS compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.custom_host = $1 AND s.deleted_at IS NULL AND s.status = 'active'";

/// Address lookup when `host_spaces.custom_host` is present without `compute_pool`.
const SPACE_ROUTING_BY_ADDRESS_V19_LEGACY_POOL: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, 'default' AS compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.address = $1 AND s.custom_host IS NULL \
       AND s.deleted_at IS NULL AND s.status = 'active'";

/// Pre-v19 query when `host_spaces.custom_host` has not been expanded yet.
const SPACE_ROUTING_BY_ADDRESS: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, s.compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.address = $1 AND s.deleted_at IS NULL AND s.status = 'active'";

/// Internal control must find disabled and soft-deleted Spaces too, so an
/// owner Pod can still be told to freeze or stop workers while draining.
const SPACE_ROUTING_BY_ID: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, s.compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.id = $1";

/// Pre-expand queries read Host schema v14 rows, where every Space belongs to
/// the default pool.
const SPACE_ROUTING_BY_ADDRESS_LEGACY: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, 'default' AS compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.address = $1 AND s.deleted_at IS NULL AND s.status = 'active'";

const SPACE_ROUTING_BY_ID_LEGACY: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id, 'default' AS compute_pool FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.id = $1";

/// The read-only PostgreSQL routing directory.
#[derive(Clone, Debug)]
pub struct PostgresDirectory {
    pool: PgPool,
    local_compute_pools: Vec<String>,
    /// Owner Pods from the most recent local-pool membership snapshot.
    nodes: Arc<RwLock<HashMap<Uuid, ClusterNode>>>,
    /// Whether `cluster_nodes.compute_pool` exists (Space schema 46 expanded).
    cluster_nodes_compute_pool: Arc<AtomicBool>,
    /// Whether `host_spaces.compute_pool` exists (Host schema 15 expanded).
    host_spaces_compute_pool: Arc<AtomicBool>,
    /// Whether `host_spaces.custom_host` exists (Host schema 19 expanded).
    host_spaces_custom_host: Arc<AtomicBool>,
}

impl PostgresDirectory {
    /// Connects with the restricted Gateway role and validates its privileges,
    /// using the default Gateway and runtime role names and pool size.
    pub async fn connect(url: &str) -> Result<Self, DirectoryError> {
        Self::connect_with_config_and_compute_pools(
            &GatewayDatabaseConfig::new(url),
            &[DEFAULT_COMPUTE_POOL.to_owned()],
        )
        .await
    }

    /// Connects with validated [`GatewayDatabaseConfig`] settings and loads only
    /// the given local compute pools into the routing snapshot.
    pub async fn connect_with_config_and_compute_pools(
        config: &GatewayDatabaseConfig,
        local_compute_pools: &[String],
    ) -> Result<Self, DirectoryError> {
        config.validate().map_err(|error| DirectoryError(error.0))?;
        let options: PgConnectOptions = config
            .url
            .parse()
            .map_err(|error| DirectoryError(format!("NEHA_DATABASE_URL: {error}")))?;
        let pool = PgPoolOptions::new()
            .max_connections(config.effective_max_connections())
            .acquire_timeout(GATEWAY_ACQUIRE_TIMEOUT)
            .idle_timeout(GATEWAY_IDLE_TIMEOUT)
            .max_lifetime(GATEWAY_MAX_LIFETIME)
            .connect_with(options.statement_cache_capacity(0))
            .await
            .map_err(|error| DirectoryError(format!("Gateway PostgreSQL connect: {error}")))?;
        let (role, superuser, bypass): (String, bool, bool) = sqlx::query_as(
            "SELECT current_user, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&pool)
        .await
        .map_err(|error| DirectoryError(format!("Gateway PostgreSQL role: {error}")))?;
        if role != config.gateway_role {
            return Err(DirectoryError(format!(
                "NEHA_DATABASE_URL must connect as {}, not {role}",
                config.gateway_role
            )));
        }
        if superuser || bypass {
            return Err(DirectoryError(
                "the Gateway PostgreSQL role must not be a superuser or have BYPASSRLS".to_owned(),
            ));
        }
        for table in ["cluster_nodes", "host_spaces", "space_leases"] {
            let allowed: bool =
                sqlx::query_scalar("SELECT has_table_privilege(current_user, $1, 'SELECT')")
                    .bind(table)
                    .fetch_one(&pool)
                    .await
                    .map_err(|error| {
                        DirectoryError(format!("Gateway PostgreSQL grant: {error}"))
                    })?;
            if !allowed {
                return Err(DirectoryError(format!(
                    "the Gateway PostgreSQL role cannot read {table}"
                )));
            }
        }
        let reads_other_tables: bool = sqlx::query_scalar(
            "SELECT EXISTS( \
             SELECT 1 FROM pg_catalog.pg_class c \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = current_schema() \
             AND c.relkind IN ('r', 'p', 'v', 'm', 'f') \
             AND c.relname NOT IN ('cluster_nodes', 'host_spaces', 'space_leases') \
             AND has_table_privilege(current_user, c.oid, 'SELECT'))",
        )
        .fetch_one(&pool)
        .await
        .map_err(|error| DirectoryError(format!("Gateway PostgreSQL grant: {error}")))?;
        if reads_other_tables {
            return Err(DirectoryError(
                "the Gateway PostgreSQL role must not read other Neha tables".to_owned(),
            ));
        }
        let policy_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS( \
             SELECT 1 FROM pg_policies \
             WHERE schemaname = current_schema() AND tablename = 'space_leases' \
             AND policyname = 'neha_gateway_routing')",
        )
        .fetch_one(&pool)
        .await
        .map_err(|error| DirectoryError(format!("Gateway PostgreSQL policy: {error}")))?;
        if !policy_exists {
            return Err(DirectoryError(
                "the Gateway routing policy is missing; run schema initialization with NEHA_PG_INIT_DATABASE_URL".to_owned(),
            ));
        }
        let directory = Self {
            pool,
            local_compute_pools: local_compute_pools.to_vec(),
            nodes: Arc::new(RwLock::new(HashMap::new())),
            cluster_nodes_compute_pool: Arc::new(AtomicBool::new(false)),
            host_spaces_compute_pool: Arc::new(AtomicBool::new(false)),
            host_spaces_custom_host: Arc::new(AtomicBool::new(false)),
        };
        directory.detect_compute_pool_columns().await?;
        Ok(directory)
    }
}

impl ClusterDirectory for PostgresDirectory {
    fn nodes_snapshot(&self) -> BoxFuture<'_, Result<Vec<ClusterNode>, DirectoryError>> {
        Box::pin(self.read_nodes())
    }

    fn lookup_space_by_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        let address = address.to_owned();
        Box::pin(async move { self.read_space_by_address(&address).await })
    }

    fn lookup_space_by_custom_host<'a>(
        &'a self,
        host: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpacePlacement>, DirectoryError>> {
        let host = host.to_owned();
        Box::pin(async move { self.read_space_by_custom_host(&host).await })
    }

    fn lookup_space_by_id(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(self.read_space_by_id(id))
    }
}

impl PostgresDirectory {
    /// Detects optional rollout columns (`compute_pool`, `custom_host`) so a
    /// Gateway rolling out before schema expand keeps routing legacy rows.
    async fn detect_compute_pool_columns(&self) -> Result<(), DirectoryError> {
        let present = tokio::time::timeout(GATEWAY_QUERY_TIMEOUT, async {
            let mut present = [false; 3];
            for (index, (table, column)) in [
                ("cluster_nodes", "compute_pool"),
                ("host_spaces", "compute_pool"),
                ("host_spaces", "custom_host"),
            ]
            .into_iter()
            .enumerate()
            {
                present[index] = sqlx::query_scalar(
                    "SELECT EXISTS( \
                     SELECT 1 FROM pg_catalog.pg_attribute a \
                     JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = current_schema() \
                     AND c.relname = $1 \
                     AND a.attname = $2 \
                     AND a.attnum > 0 \
                     AND NOT a.attisdropped)",
                )
                .bind(table)
                .bind(column)
                .fetch_one(&self.pool)
                .await
                .map_err(|error| DirectoryError(format!("Gateway schema probe: {error}")))?;
            }
            Ok::<_, DirectoryError>(present)
        })
        .await
        .map_err(|_| DirectoryError("Gateway schema probe timed out".to_owned()))??;
        // Publish all probes together so a failed or cancelled probe leaves
        // the previous detection state intact.
        self.cluster_nodes_compute_pool
            .store(present[0], Ordering::SeqCst);
        self.host_spaces_compute_pool
            .store(present[1], Ordering::SeqCst);
        self.host_spaces_custom_host
            .store(present[2], Ordering::SeqCst);
        Ok(())
    }

    /// Chooses the membership query and reports whether it binds the local
    /// compute-pool filter.
    ///
    /// The flag is read once so `read_nodes` never binds `$1` for one query
    /// text and then runs another after an expand-time flag flip.
    async fn cluster_nodes_search_path(&self) -> Result<(String, bool), DirectoryError> {
        let mut has_compute_pool = self.cluster_nodes_compute_pool.load(Ordering::SeqCst);
        if !has_compute_pool
            || !self.host_spaces_compute_pool.load(Ordering::SeqCst)
            || !self.host_spaces_custom_host.load(Ordering::SeqCst)
        {
            self.detect_compute_pool_columns().await?;
            has_compute_pool = self.cluster_nodes_compute_pool.load(Ordering::SeqCst);
        }
        if has_compute_pool {
            Ok((
                format!(
                    "SELECT pod_id, pod_addr, draining, compute_pool FROM cluster_nodes \
                     WHERE compute_pool = ANY($1) \
                     AND last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds'"
                ),
                true,
            ))
        } else {
            Ok((
                format!(
                    "SELECT pod_id, pod_addr, draining, 'default' AS compute_pool FROM cluster_nodes \
                     WHERE last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds'"
                ),
                false,
            ))
        }
    }

    async fn read_nodes(&self) -> Result<Vec<ClusterNode>, DirectoryError> {
        tokio::time::timeout(GATEWAY_QUERY_TIMEOUT, async {
            let (sql, has_compute_pool) = self.cluster_nodes_search_path().await?;
            let query = sqlx::query(sqlx::AssertSqlSafe(sql));
            let node_rows = if has_compute_pool {
                query
                    .bind(&self.local_compute_pools)
                    .fetch_all(&self.pool)
                    .await
            } else {
                query.fetch_all(&self.pool).await
            }
            .map_err(|error| DirectoryError(format!("Gateway cluster_nodes: {error}")))?;
            let mut nodes = Vec::with_capacity(node_rows.len());
            let mut by_pod = HashMap::with_capacity(node_rows.len());
            for row in node_rows {
                let pod_id: Uuid = row
                    .try_get("pod_id")
                    .map_err(|error| DirectoryError(error.to_string()))?;
                let addr = row
                    .try_get::<String, _>("pod_addr")
                    .ok()
                    .and_then(|value| value.parse::<SocketAddr>().ok());
                let Some(addr) = addr.filter(|addr| routable_node_addr(*addr)) else {
                    continue;
                };
                let compute_pool: String = row
                    .try_get("compute_pool")
                    .map_err(|error| DirectoryError(error.to_string()))?;
                if !self.local_compute_pools.contains(&compute_pool) {
                    continue;
                }
                let node = ClusterNode {
                    pod_id,
                    addr,
                    draining: row
                        .try_get("draining")
                        .map_err(|error| DirectoryError(error.to_string()))?,
                    compute_pool,
                };
                by_pod.insert(pod_id, node.clone());
                nodes.push(node);
            }
            *self.nodes.write().expect("Gateway directory nodes lock") = by_pod;
            Ok::<_, DirectoryError>(nodes)
        })
        .await
        .map_err(|_| DirectoryError("Gateway cluster_nodes timed out".to_owned()))?
    }

    async fn read_space_by_address(
        &self,
        address: &str,
    ) -> Result<Option<SpacePlacement>, DirectoryError> {
        tokio::time::timeout(GATEWAY_QUERY_TIMEOUT, async {
            let has_pool = self.host_spaces_compute_pool.load(Ordering::SeqCst);
            let has_custom = self.host_spaces_custom_host.load(Ordering::SeqCst);
            let sql = match (has_pool, has_custom) {
                (true, true) => SPACE_ROUTING_BY_ADDRESS_V19,
                (false, true) => SPACE_ROUTING_BY_ADDRESS_V19_LEGACY_POOL,
                (true, false) => SPACE_ROUTING_BY_ADDRESS,
                (false, false) => SPACE_ROUTING_BY_ADDRESS_LEGACY,
            };
            let row = sqlx::query(sql)
                .bind(address)
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| DirectoryError(format!("Gateway host_spaces.address: {error}")))?;
            self.placement(row)
        })
        .await
        .map_err(|_| DirectoryError("Gateway host_spaces.address timed out".to_owned()))?
    }

    async fn read_space_by_custom_host(
        &self,
        host: &str,
    ) -> Result<Option<SpacePlacement>, DirectoryError> {
        if !self.host_spaces_custom_host.load(Ordering::SeqCst) {
            return Ok(None);
        }
        tokio::time::timeout(GATEWAY_QUERY_TIMEOUT, async {
            let sql = if self.host_spaces_compute_pool.load(Ordering::SeqCst) {
                SPACE_ROUTING_BY_CUSTOM_HOST
            } else {
                SPACE_ROUTING_BY_CUSTOM_HOST_LEGACY_POOL
            };
            let row = sqlx::query(sql)
                .bind(host)
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| {
                    DirectoryError(format!("Gateway host_spaces.custom_host: {error}"))
                })?;
            self.placement(row)
        })
        .await
        .map_err(|_| DirectoryError("Gateway host_spaces.custom_host timed out".to_owned()))?
    }

    async fn read_space_by_id(&self, id: Id) -> Result<Option<SpacePlacement>, DirectoryError> {
        tokio::time::timeout(GATEWAY_QUERY_TIMEOUT, async {
            let sql = if self.host_spaces_compute_pool.load(Ordering::SeqCst) {
                SPACE_ROUTING_BY_ID
            } else {
                SPACE_ROUTING_BY_ID_LEGACY
            };
            let row = sqlx::query(sql)
                .bind(id.to_string())
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| DirectoryError(format!("Gateway host_spaces.id: {error}")))?;
            self.placement(row)
        })
        .await
        .map_err(|_| DirectoryError("Gateway host_spaces.id timed out".to_owned()))?
    }

    fn placement(&self, row: Option<PgRow>) -> Result<Option<SpacePlacement>, DirectoryError> {
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Id = row
            .try_get::<String, _>("id")
            .map_err(|error| DirectoryError(error.to_string()))?
            .parse()
            .map_err(|error| DirectoryError(format!("host Space id: {error}")))?;
        let status: String = row
            .try_get("status")
            .map_err(|error| DirectoryError(error.to_string()))?;
        let deleted_at: Option<i64> = row
            .try_get("deleted_at")
            .map_err(|error| DirectoryError(error.to_string()))?;
        let owner_pod: Option<Uuid> = row
            .try_get("owner_pod_id")
            .map_err(|error| DirectoryError(error.to_string()))?;
        let compute_pool: String = row
            .try_get("compute_pool")
            .map_err(|error| DirectoryError(error.to_string()))?;
        let owner = owner_pod.and_then(|pod_id| {
            self.nodes
                .read()
                .expect("Gateway directory nodes lock")
                .get(&pod_id)
                .filter(|node| node.compute_pool == compute_pool)
                .map(|node| node.addr)
        });
        Ok(Some(SpacePlacement {
            id,
            owner,
            owner_pod,
            active: deleted_at.is_none() && status == "active",
            compute_pool,
        }))
    }
}

/// Returns whether a registered Pod address can be a routing target.
fn routable_node_addr(addr: SocketAddr) -> bool {
    !neha::cluster::is_unspecified_ip(addr.ip()) && addr.port() != 0
}

#[cfg(test)]
mod tests {
    use super::{
        ClusterNode, HashMap, PgConnectOptions, PgPoolOptions, PostgresDirectory,
        routable_node_addr,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, RwLock};
    use std::time::Duration;
    use tokio::time::Instant;
    use uuid::Uuid;

    /// Builds a directory whose pool points at a listener that never answers
    /// the PostgreSQL handshake, simulating a black-holed database connection.
    async fn stalled_directory(
        nodes: HashMap<Uuid, ClusterNode>,
        cluster_nodes_compute_pool: bool,
        host_spaces_compute_pool: bool,
    ) -> (PostgresDirectory, tokio::net::TcpListener) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let options: PgConnectOptions = format!("postgres://gateway@127.0.0.1:{port}/neha")
            .parse()
            .unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(5))
            .connect_lazy_with(options.statement_cache_capacity(0));
        (
            PostgresDirectory {
                pool,
                local_compute_pools: vec!["default".to_owned()],
                nodes: Arc::new(RwLock::new(nodes)),
                cluster_nodes_compute_pool: Arc::new(AtomicBool::new(cluster_nodes_compute_pool)),
                host_spaces_compute_pool: Arc::new(AtomicBool::new(host_spaces_compute_pool)),
                host_spaces_custom_host: Arc::new(AtomicBool::new(host_spaces_compute_pool)),
            },
            listener,
        )
    }

    #[tokio::test]
    async fn a_stalled_routing_query_times_out_and_keeps_the_previous_nodes_snapshot() {
        let pod_id = Uuid::new_v4();
        let previous = ClusterNode {
            pod_id,
            addr: "10.42.0.8:7337".parse().unwrap(),
            draining: false,
            compute_pool: "default".to_owned(),
        };
        let (directory, _listener) =
            stalled_directory(HashMap::from([(pod_id, previous.clone())]), true, true).await;
        let started = Instant::now();
        tokio::time::pause();
        let error = directory.read_nodes().await.unwrap_err();
        let elapsed = started.elapsed();
        tokio::time::resume();
        assert!(
            error.to_string().contains("timed out"),
            "unexpected error: {error}"
        );
        // Paused-clock wakeups can fire a few milliseconds before the nominal
        // deadline when measured from an Instant taken before `pause()`.
        assert!(
            elapsed >= Duration::from_millis(4_900),
            "the read failed before the 5s bound: {elapsed:?}"
        );
        let nodes = directory.nodes.read().unwrap();
        assert_eq!(nodes.get(&pod_id), Some(&previous));
        assert!(directory.cluster_nodes_compute_pool.load(Ordering::SeqCst));
        assert!(directory.host_spaces_compute_pool.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_timed_out_column_probe_keeps_the_previous_detection_state() {
        let (directory, _listener) = stalled_directory(HashMap::new(), true, false).await;
        let started = Instant::now();
        tokio::time::pause();
        let error = directory.detect_compute_pool_columns().await.unwrap_err();
        let elapsed = started.elapsed();
        tokio::time::resume();
        assert!(
            error.to_string().contains("timed out"),
            "unexpected error: {error}"
        );
        // Paused-clock wakeups can fire a few milliseconds before the nominal
        // deadline when measured from an Instant taken before `pause()`.
        assert!(
            elapsed >= Duration::from_millis(4_900),
            "the probe failed before the 5s bound: {elapsed:?}"
        );
        assert!(directory.cluster_nodes_compute_pool.load(Ordering::SeqCst));
        assert!(!directory.host_spaces_compute_pool.load(Ordering::SeqCst));
    }

    #[test]
    fn unspecified_pod_addresses_never_enter_the_routing_set() {
        assert!(routable_node_addr("10.42.0.8:7337".parse().unwrap()));
        assert!(routable_node_addr("[2001:db8::8]:7337".parse().unwrap()));
        for value in [
            "0.0.0.0:7337",
            "[::]:7337",
            "[::ffff:0.0.0.0]:7337",
            "10.42.0.8:0",
        ] {
            assert!(!routable_node_addr(value.parse().unwrap()));
        }
    }
}
