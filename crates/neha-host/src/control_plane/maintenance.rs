//! The Control Plane's maintenance authority: cross-Host leases, Session and
//! Push Relay cleanup, and the PostgreSQL `LISTEN`/`NOTIFY` listener that wakes
//! Push Relay streams across Pods.

use super::ControlPlane;
#[cfg(feature = "postgres")]
use super::push_relay::PG_NOTIFY_CHANNEL;
use super::store::{HostError, HostMaintenanceLock, HostStore};

/// The authoritative maintenance handle of one Control Plane.
///
/// Background tasks take their cross-process leases and cleanup work through
/// this handle; the raw [`HostStore`] stays inside `neha-host`.
pub struct HostMaintenance<'a> {
    control_plane: &'a ControlPlane,
}

impl<'a> HostMaintenance<'a> {
    pub(crate) const fn new(control_plane: &'a ControlPlane) -> Self {
        Self { control_plane }
    }

    fn store(&self) -> &'a HostStore {
        &self.control_plane.store
    }

    /// Takes the deployment-wide maintenance lease when the backend has one.
    pub async fn try_lock(&self) -> Result<Option<HostMaintenanceLock>, HostError> {
        self.store().try_maintenance_lock().await
    }

    /// Takes the maintenance lease for one compute pool.
    pub async fn try_pool_lock(
        &self,
        compute_pool: &str,
    ) -> Result<Option<HostMaintenanceLock>, HostError> {
        self.store().try_pool_maintenance_lock(compute_pool).await
    }

    /// Takes the Push Relay maintenance lease, which is independent of the
    /// deployment maintenance lease.
    pub async fn try_push_relay_lock(&self) -> Result<Option<HostMaintenanceLock>, HostError> {
        self.store().try_push_relay_maintenance_lock().await
    }

    /// Deletes expired root Sessions, their derived Space credentials, and
    /// expired handoffs.
    pub async fn prune_expired_sessions(&self, now: i64) -> Result<(), HostError> {
        self.store().prune_expired_sessions(now).await
    }

    /// Deletes Cluster membership rows whose heartbeat has been stale for an hour.
    pub async fn prune_stale_cluster_nodes(&self) -> Result<u64, HostError> {
        self.store().prune_stale_cluster_nodes().await
    }

    /// Collects stale Push Relay channels and expired queued messages.
    pub async fn maintain_push_relay(&self, now: i64) -> Result<(usize, usize), HostError> {
        self.store().maintain_push_relay(now).await
    }

    /// Returns whether this deployment has a PostgreSQL control pool that can
    /// deliver cross-Pod Push Relay wakes through `LISTEN`/`NOTIFY`.
    pub fn supports_push_relay_wakes(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.control_plane.control_pool().is_some()
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    /// Connects the Push Relay notification listener to the control pool.
    ///
    /// Returns `None` on a SQLite deployment or when PostgreSQL is unreachable;
    /// the Push Relay loop retries the connection on its next tick.
    pub async fn connect_push_relay_wakes(&self) -> Option<PushRelayListener> {
        #[cfg(feature = "postgres")]
        {
            let pool = self.control_plane.control_pool()?;
            match sqlx::postgres::PgListener::connect_with(&pool).await {
                Ok(mut listener) => match listener.listen(PG_NOTIFY_CHANNEL).await {
                    Ok(()) => Some(PushRelayListener {
                        listener: Some(listener),
                    }),
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.push_relay.listen_failed",
                            error = %error,
                            "the Push Relay listener could not subscribe; short polling covers delivery"
                        );
                        None
                    }
                },
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.push_relay.listener_connect_failed",
                        error = %error,
                        "the Push Relay listener could not connect; short polling covers delivery"
                    );
                    None
                }
            }
        }
        #[cfg(not(feature = "postgres"))]
        {
            None
        }
    }
}

/// The PostgreSQL notification listener, or a no-op on SQLite.
pub struct PushRelayListener {
    #[cfg(feature = "postgres")]
    listener: Option<sqlx::postgres::PgListener>,
}

impl PushRelayListener {
    /// Returns whether this listener still holds a live subscribed connection.
    pub fn is_connected(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.listener.is_some()
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    /// Waits for one notification and returns its channel payload, or `None`
    /// when the connection dropped.
    ///
    /// The wait is cancel-safe, so the caller can race it with its tick and
    /// shutdown signal in a `select!`. A lost connection is dropped and
    /// reported as `None`, so the caller backs off and reconnects while every
    /// open SSE stream falls back to its short backlog recheck interval.
    pub async fn recv(&mut self) -> Option<String> {
        #[cfg(feature = "postgres")]
        {
            let listener = self.listener.as_mut()?;
            match listener.try_recv().await {
                Ok(Some(notification)) => Some(notification.payload().to_owned()),
                Ok(None) => {
                    // A dropped connection was closed by sqlx; this loop drops
                    // the listener and backs off before reconnecting.
                    self.listener = None;
                    None
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.push_relay.listen_failed",
                        error = %error,
                        "the Push Relay listener will reconnect"
                    );
                    self.listener = None;
                    None
                }
            }
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = self;
            std::future::pending::<Option<String>>().await
        }
    }
}
