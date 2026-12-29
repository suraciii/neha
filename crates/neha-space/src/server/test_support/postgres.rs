//! PostgreSQL fixtures and accessors exposed through the Space test seam.

use std::sync::Arc;

use neha_record_sql::store::StoreError;

use crate::home::Home;

use super::super::{ServerError, SpaceServer};

/// Opens an independent PostgreSQL runtime for multi-owner tests.
pub async fn open_postgres(
    home: Home,
    pool: neha_record_sql::db::PgPool,
    control_pool: neha_record_sql::db::PgPool,
    space_id: neha::id::Id,
) -> Result<SpaceServer, ServerError> {
    SpaceServer::open_postgres_for_test(home, pool, control_pool, space_id).await
}

/// Fails the next PostgreSQL activation after its lease is acquired.
pub fn fail_next_open_for_test(space_id: neha::id::Id) {
    SpaceServer::fail_next_open_for_test(space_id);
}

/// Opens a PostgreSQL test runtime with an injected expiry clock.
pub async fn open_postgres_with_clock(
    home: Home,
    pool: neha_record_sql::db::PgPool,
    control_pool: neha_record_sql::db::PgPool,
    space_id: neha::id::Id,
    clock: Arc<dyn neha_record::clock::Clock>,
) -> Result<SpaceServer, ServerError> {
    SpaceServer::open_postgres_for_test_with_clock(home, pool, control_pool, space_id, clock).await
}

/// Simulates SIGKILL by stopping heartbeats without releasing the lease.
pub async fn simulate_crash_for_test(server: &SpaceServer) {
    server.record.simulate_crash_for_test().await;
}

/// Starts the real Automation scheduler for a cold runtime.
pub async fn spawn_automation_for_test(
    server: Arc<SpaceServer>,
) -> Result<tokio::task::JoinHandle<()>, String> {
    crate::commands::automation_loop::spawn(
        Arc::clone(&server.plane),
        server.run_deps(),
        server.subscribe_stopping(),
    )
    .await
}

/// Returns the acquired fencing token.
pub fn fencing_token_for_test(server: &SpaceServer) -> u64 {
    server.ownership.fencing_token()
}

/// Returns the Pod identifier for database-clock failure injection.
pub fn pod_id_for_test(server: &SpaceServer) -> Option<uuid::Uuid> {
    server
        .backend
        .cluster_node
        .as_ref()
        .map(|node| node.pod_id())
}

/// Stops the Pod heartbeat without waiting for real time.
pub async fn stop_heartbeat_for_test(server: &SpaceServer) {
    if let Some(node) = server.backend.cluster_node.as_ref() {
        node.stop_heartbeat_for_test().await;
    }
}

/// Advances the monotonic watchdog past its eight-second deadline.
pub fn expire_watchdog_for_test(server: &SpaceServer) {
    if let Some(node) = server.backend.cluster_node.as_ref() {
        node.expire_watchdog_for_test();
    }
}

/// Persists the draining marker through the control pool.
pub async fn drain_for_test(server: &SpaceServer) -> Result<(), StoreError> {
    server
        .backend
        .cluster_node
        .as_ref()
        .expect("a PostgreSQL runtime has a Pod")
        .drain()
        .await
        .map_err(StoreError::from)
}

/// Renews the Pod row without touching any Space lease.
pub async fn renew_heartbeat_for_test(server: &SpaceServer) -> Result<(), StoreError> {
    server
        .backend
        .cluster_node
        .as_ref()
        .expect("a PostgreSQL runtime has a Pod")
        .renew()
        .await
        .map_err(StoreError::from)
}

/// Writes one durable wakeup deadline under the lease.
pub async fn set_next_wakeup_for_test(
    server: &SpaceServer,
    at: Option<neha::time::Timestamp>,
) -> Result<(), StoreError> {
    server.record.set_next_wakeup_for_test(at).await
}

/// Runs the same local unload used by the fencing monitor.
pub async fn fence_local_for_test(server: &SpaceServer) -> bool {
    server.fence_local().await
}

/// Writes the passivation snapshot, verifies the wakeup index, and releases the lease.
pub async fn prepare_passivation_for_test(server: &SpaceServer) -> Result<(), StoreError> {
    server.store.prepare_passivation().await
}

/// Releases the lease under its fencing token.
pub async fn release_for_test(server: &SpaceServer) -> Result<(), StoreError> {
    server.store.backend().release().await
}

/// Writes one sealed auxiliary secret under the lease.
pub async fn put_secret_for_test(
    server: &SpaceServer,
    name: String,
    ciphertext: Vec<u8>,
) -> Result<(), StoreError> {
    server.store.backend().put_secret(name, ciphertext).await
}

/// Replaces Web Push subscriptions under the lease.
pub async fn save_push_for_test(
    server: &SpaceServer,
    subscriptions: Vec<neha_record_sql::store::StoredPushSubscription>,
) -> Result<(), StoreError> {
    server
        .store
        .backend()
        .save_push_subscriptions(subscriptions)
        .await
}

/// Returns the shared Pod membership handle for a PostgreSQL [`SpaceServer`].
pub fn cluster_node_for_test(
    server: &SpaceServer,
) -> Option<Arc<neha_record_sql::postgres::cluster::ClusterNode>> {
    server.backend.cluster_node.clone()
}
