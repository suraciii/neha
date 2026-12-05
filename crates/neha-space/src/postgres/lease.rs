//! Minimal PostgreSQL single-writer lease.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use neha::id::Id;
use sqlx::postgres::{PgConnection, PgPool};
use uuid::Uuid;

#[cfg(test)]
use super::space_query;
use super::{space_query_control, space_query_scalar};
use crate::store::StoreError;

const HEARTBEAT: Duration = Duration::from_secs(3);

/// The process's ownership of one Space.
pub struct SpaceLease {
    control_pool: PgPool,
    space_id: Id,
    owner_id: Uuid,
    fencing_token: i64,
    lost: Arc<AtomicBool>,
    heartbeat: tokio::task::JoinHandle<()>,
}

impl SpaceLease {
    /// Atomically claims a free or expired Space lease.
    pub async fn acquire(
        pool: &PgPool,
        control_pool: PgPool,
        space_id: Id,
    ) -> Result<Self, StoreError> {
        let owner_id = Uuid::new_v4();
        let fencing_token: Option<i64> = space_query_scalar(
            space_id,
            "INSERT INTO space_leases (owner_id, fencing_token, heartbeat_at) \
             VALUES (?, 1, now()) \
             ON CONFLICT(space_id) DO UPDATE SET \
               owner_id = ?, fencing_token = space_leases.fencing_token + 1, heartbeat_at = now() \
             WHERE space_leases.owner_id IS NULL \
                OR space_leases.heartbeat_at < now() - interval '15 seconds' \
             RETURNING fencing_token",
        )
        .bind(owner_id)
        .bind(owner_id)
        .fetch_optional(pool)
        .await?;
        let Some(fencing_token) = fencing_token else {
            return Err(StoreError::AlreadyOwned);
        };
        let lost = Arc::new(AtomicBool::new(false));
        let heartbeat_pool = control_pool.clone();
        let heartbeat_space = space_id;
        let heartbeat_owner = owner_id;
        let heartbeat_lost = Arc::clone(&lost);
        let heartbeat = tokio::spawn(async move {
            let mut interval = tokio::time::interval(HEARTBEAT);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let renewed = space_query_control(
                    heartbeat_space,
                    "UPDATE space_leases SET heartbeat_at = now() \
                     WHERE owner_id = ? AND fencing_token = ?",
                )
                .bind(heartbeat_owner)
                .bind(fencing_token)
                .execute_control(&heartbeat_pool)
                .await;
                match renewed {
                    Ok(result) if result.rows_affected() == 1 => {}
                    _ => {
                        heartbeat_lost.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            }
        });

        Ok(Self {
            control_pool,
            space_id,
            owner_id,
            fencing_token,
            lost,
            heartbeat,
        })
    }

    /// Fails closed after a missed heartbeat or a lease takeover.
    pub fn assert_live(&self) -> Result<(), StoreError> {
        if self.lost.load(Ordering::SeqCst) {
            return Err(StoreError::AlreadyOwned);
        }
        Ok(())
    }

    /// Pins this owner for one write transaction.
    pub async fn assert_owner(&self, connection: &mut PgConnection) -> Result<(), StoreError> {
        let owned: Option<i64> = space_query_scalar(
            self.space_id,
            "SELECT 1 FROM space_leases \
             WHERE owner_id = ? AND fencing_token = ? FOR SHARE",
        )
        .bind(self.owner_id)
        .bind(self.fencing_token)
        .fetch_optional(connection)
        .await?;
        if owned.is_none() {
            return Err(StoreError::AlreadyOwned);
        }
        Ok(())
    }

    /// Releases this owner without deleting the monotonic lease row.
    pub async fn release(&self) -> Result<(), StoreError> {
        self.heartbeat.abort();
        space_query_control(
            self.space_id,
            "UPDATE space_leases SET owner_id = NULL, heartbeat_at = NULL \
             WHERE owner_id = ? AND fencing_token = ?",
        )
        .bind(self.owner_id)
        .bind(self.fencing_token)
        .execute_control(&self.control_pool)
        .await?;
        Ok(())
    }
}

impl Drop for SpaceLease {
    fn drop(&mut self) {
        self.heartbeat.abort();
    }
}

/// Moves a lease heartbeat past its expiry for a deterministic test.
#[cfg(test)]
pub async fn expire_lease_for_test(pool: &PgPool, space_id: Id) -> Result<(), sqlx::Error> {
    space_query(
        space_id,
        "UPDATE space_leases SET heartbeat_at = now() - interval '16 seconds'",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Stops renewal while a test controls expiry.
#[cfg(test)]
pub fn stop_heartbeat_for_test(lease: &SpaceLease) {
    lease.heartbeat.abort();
}

/// Runs the heartbeat statement through its reserved-capacity path.
#[cfg(test)]
pub async fn renew_for_test(lease: &SpaceLease) -> Result<bool, sqlx::Error> {
    let result = space_query_control(
        lease.space_id,
        "UPDATE space_leases SET heartbeat_at = now() \
         WHERE owner_id = ? AND fencing_token = ?",
    )
    .bind(lease.owner_id)
    .bind(lease.fencing_token)
    .execute_control(&lease.control_pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Reads the current fencing token for assertions.
#[cfg(test)]
pub async fn fencing_token_for_test(
    pool: &PgPool,
    space_id: Id,
) -> Result<Option<i64>, sqlx::Error> {
    space_query_scalar(space_id, "SELECT fencing_token FROM space_leases")
        .fetch_optional(pool)
        .await
}
