//! PostgreSQL-backed Cluster membership and placement reads.

use std::net::SocketAddr;

use neha::cluster::CLUSTER_LEASE_TTL_SECS;
use neha::id::Id;
use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use uuid::Uuid;

use crate::directory::{
    ClusterDirectory, ClusterNode, ClusterSnapshot, DirectoryError, SpacePlacement,
};

/// The read-only PostgreSQL routing directory.
#[derive(Clone, Debug)]
pub struct PostgresDirectory {
    pool: PgPool,
}

impl PostgresDirectory {
    /// Connects with the restricted Gateway role and validates its privileges.
    pub async fn connect(url: &str) -> Result<Self, DirectoryError> {
        let expected_role = std::env::var("NEHA_PG_GATEWAY_ROLE")
            .ok()
            .map(|role| role.trim().to_owned())
            .filter(|role| !role.is_empty())
            .unwrap_or_else(|| "neha_gateway".to_owned());
        if !expected_role.bytes().enumerate().all(|(index, byte)| {
            if index == 0 {
                byte.is_ascii_alphabetic() || byte == b'_'
            } else {
                byte.is_ascii_alphanumeric() || byte == b'_'
            }
        }) {
            return Err(DirectoryError(
                "NEHA_PG_GATEWAY_ROLE must be a simple SQL identifier".to_owned(),
            ));
        }
        let runtime_role = std::env::var("NEHA_PG_RUNTIME_ROLE")
            .ok()
            .map(|role| role.trim().to_owned())
            .filter(|role| !role.is_empty())
            .unwrap_or_else(|| "neha_runtime".to_owned());
        validate_role_separation(&expected_role, &runtime_role)?;
        let options: PgConnectOptions = url
            .parse()
            .map_err(|error| DirectoryError(format!("NEHA_DATABASE_URL: {error}")))?;
        let max_connections = std::env::var("NEHA_PG_MAX_CONNECTIONS")
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(4)
            .clamp(1, 32);
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .connect_with(options.statement_cache_capacity(0))
            .await
            .map_err(|error| DirectoryError(format!("Gateway PostgreSQL connect: {error}")))?;
        let (role, superuser, bypass): (String, bool, bool) = sqlx::query_as(
            "SELECT current_user, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&pool)
        .await
        .map_err(|error| DirectoryError(format!("Gateway PostgreSQL role: {error}")))?;
        if role != expected_role {
            return Err(DirectoryError(format!(
                "NEHA_DATABASE_URL must connect as {expected_role}, not {role}"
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
        Ok(Self { pool })
    }
}

impl ClusterDirectory for PostgresDirectory {
    fn snapshot(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<ClusterSnapshot, DirectoryError>> {
        Box::pin(self.read_snapshot())
    }
}

impl PostgresDirectory {
    async fn read_snapshot(&self) -> Result<ClusterSnapshot, DirectoryError> {
        let mut transaction = self
            .pool
            .begin()
            .await
            .map_err(|error| DirectoryError(format!("Gateway routing snapshot: {error}")))?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(|error| DirectoryError(format!("Gateway routing snapshot: {error}")))?;
        let node_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT pod_id, pod_addr, draining FROM cluster_nodes \
             WHERE last_heartbeat >= now() - interval '{CLUSTER_LEASE_TTL_SECS} seconds'",
        )))
        .fetch_all(&mut *transaction)
        .await
        .map_err(|error| DirectoryError(format!("Gateway cluster_nodes: {error}")))?;
        let mut nodes = Vec::with_capacity(node_rows.len());
        let mut by_pod = std::collections::HashMap::new();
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
            let node = ClusterNode {
                pod_id,
                addr,
                draining: row
                    .try_get("draining")
                    .map_err(|error| DirectoryError(error.to_string()))?,
            };
            by_pod.insert(pod_id, node.addr);
            nodes.push(node);
        }
        let space_rows = sqlx::query(
            "SELECT s.id, s.address, s.status, s.deleted_at, l.owner_pod_id FROM host_spaces s \
             LEFT JOIN space_leases l ON l.space_id::text = s.id",
        )
        .fetch_all(&mut *transaction)
        .await
        .map_err(|error| DirectoryError(format!("Gateway space_leases: {error}")))?;
        let mut active = std::collections::HashMap::with_capacity(space_rows.len());
        let mut by_id = std::collections::HashMap::with_capacity(space_rows.len());
        for row in space_rows {
            let id: Id = row
                .try_get::<String, _>("id")
                .map_err(|error| DirectoryError(error.to_string()))?
                .parse()
                .map_err(|error| DirectoryError(format!("host Space id: {error}")))?;
            let address: String = row
                .try_get("address")
                .map_err(|error| DirectoryError(error.to_string()))?;
            let status: String = row
                .try_get("status")
                .map_err(|error| DirectoryError(error.to_string()))?;
            let deleted_at: Option<i64> = row
                .try_get("deleted_at")
                .map_err(|error| DirectoryError(error.to_string()))?;
            let owner_pod: Option<Uuid> = row
                .try_get("owner_pod_id")
                .map_err(|error| DirectoryError(error.to_string()))?;
            let owner = owner_pod.and_then(|pod_id| by_pod.get(&pod_id).copied());
            let placement = SpacePlacement {
                id,
                owner,
                active: deleted_at.is_none() && status == "active",
            };
            if placement.active {
                active.insert(address, placement.clone());
            }
            by_id.insert(id, placement);
        }
        transaction
            .commit()
            .await
            .map_err(|error| DirectoryError(format!("Gateway routing snapshot: {error}")))?;
        Ok(ClusterSnapshot {
            active,
            by_id,
            nodes,
        })
    }
}

/// Returns whether a registered Pod address can be a routing target.
fn routable_node_addr(addr: SocketAddr) -> bool {
    let unspecified = match addr.ip() {
        std::net::IpAddr::V4(ip) => ip.is_unspecified(),
        std::net::IpAddr::V6(ip) => {
            ip.is_unspecified() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_unspecified())
        }
    };
    !unspecified && addr.port() != 0
}

fn validate_role_separation(gateway_role: &str, runtime_role: &str) -> Result<(), DirectoryError> {
    if gateway_role == runtime_role {
        return Err(DirectoryError(
            "NEHA_PG_GATEWAY_ROLE must differ from NEHA_PG_RUNTIME_ROLE".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::routable_node_addr;
    use super::validate_role_separation;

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

    #[test]
    fn the_gateway_and_runtime_roles_must_differ() {
        assert!(validate_role_separation("neha_gateway", "neha_runtime").is_ok());
        assert!(validate_role_separation("neha_runtime", "neha_runtime").is_err());
    }
}
