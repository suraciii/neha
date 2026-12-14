//! PostgreSQL-backed Cluster membership and placement reads.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

use futures_util::future::BoxFuture;
use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgRow};
use uuid::Uuid;

use crate::config::GatewayDatabaseConfig;
use crate::directory::{ClusterDirectory, ClusterNode, DirectoryError, SpacePlacement};

/// Public traffic may only reach active, non-deleted Spaces. The `address`
/// UNIQUE index keeps this a single-row read.
const SPACE_ROUTING_BY_ADDRESS: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.address = $1 AND s.deleted_at IS NULL AND s.status = 'active'";

/// Internal control must find disabled and soft-deleted Spaces too, so an
/// owner Pod can still be told to freeze or stop workers while draining.
const SPACE_ROUTING_BY_ID: &str = "SELECT s.id, s.address, s.status, s.deleted_at, \
     l.owner_pod_id FROM host_spaces s \
     LEFT JOIN space_leases l ON l.space_id = s.id::uuid \
     WHERE s.id = $1";

/// The read-only PostgreSQL routing directory.
#[derive(Clone, Debug)]
pub struct PostgresDirectory {
    pool: PgPool,
    /// Owner Pod addresses from the most recent membership snapshot.
    nodes: Arc<RwLock<HashMap<Uuid, SocketAddr>>>,
}

impl PostgresDirectory {
    /// Connects with the restricted Gateway role and validates its privileges,
    /// using the default Gateway and runtime role names and pool size.
    pub async fn connect(url: &str) -> Result<Self, DirectoryError> {
        Self::connect_with_config(&GatewayDatabaseConfig::new(url)).await
    }

    /// Connects with validated [`GatewayDatabaseConfig`] settings and validates
    /// the Gateway role's privileges and routing policy.
    pub async fn connect_with_config(
        config: &GatewayDatabaseConfig,
    ) -> Result<Self, DirectoryError> {
        config.validate().map_err(|error| DirectoryError(error.0))?;
        let options: PgConnectOptions = config
            .url
            .parse()
            .map_err(|error| DirectoryError(format!("NEHA_DATABASE_URL: {error}")))?;
        let pool = PgPoolOptions::new()
            .max_connections(config.effective_max_connections())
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
             SELECT 1 FROM information_schema.tables t \
             WHERE t.table_schema = current_schema() \
             AND t.table_name NOT IN ('cluster_nodes', 'host_spaces', 'space_leases') \
             AND has_table_privilege(current_user, format('%I.%I', t.table_schema, t.table_name), 'SELECT'))",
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
        Ok(Self {
            pool,
            nodes: Arc::new(RwLock::new(HashMap::new())),
        })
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

    fn lookup_space_by_id(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<SpacePlacement>, DirectoryError>> {
        Box::pin(self.read_space_by_id(id))
    }
}

impl PostgresDirectory {
    async fn read_nodes(&self) -> Result<Vec<ClusterNode>, DirectoryError> {
        let node_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT pod_id, pod_addr, draining FROM cluster_nodes \
             WHERE last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds'",
        )))
        .fetch_all(&self.pool)
        .await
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
            by_pod.insert(pod_id, addr);
            nodes.push(ClusterNode {
                pod_id,
                addr,
                draining: row
                    .try_get("draining")
                    .map_err(|error| DirectoryError(error.to_string()))?,
            });
        }
        *self.nodes.write().expect("Gateway directory nodes lock") = by_pod;
        Ok(nodes)
    }

    async fn read_space_by_address(
        &self,
        address: &str,
    ) -> Result<Option<SpacePlacement>, DirectoryError> {
        let row = sqlx::query(SPACE_ROUTING_BY_ADDRESS)
            .bind(address)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| DirectoryError(format!("Gateway host_spaces.address: {error}")))?;
        self.placement(row)
    }

    async fn read_space_by_id(&self, id: Id) -> Result<Option<SpacePlacement>, DirectoryError> {
        let row = sqlx::query(SPACE_ROUTING_BY_ID)
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| DirectoryError(format!("Gateway host_spaces.id: {error}")))?;
        self.placement(row)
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
        let owner = owner_pod.and_then(|pod_id| {
            self.nodes
                .read()
                .expect("Gateway directory nodes lock")
                .get(&pod_id)
                .copied()
        });
        Ok(Some(SpacePlacement {
            id,
            owner,
            active: deleted_at.is_none() && status == "active",
        }))
    }
}

/// Returns whether a registered Pod address can be a routing target.
fn routable_node_addr(addr: SocketAddr) -> bool {
    !neha::cluster::is_unspecified_ip(addr.ip()) && addr.port() != 0
}

#[cfg(test)]
mod tests {
    use super::routable_node_addr;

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
