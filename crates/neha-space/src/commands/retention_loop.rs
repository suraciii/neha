//! Periodic bounded retention for historical `events` rows and 7-day
//! `commands` idempotency receipts.
//!
//! Runs inside each live Space runtime (standalone and clustered) with an
//! initial offset + deterministic jitter so Space cold-wake bursts and
//! multi-Space Cluster Pods never stampede maintenance writes simultaneously.

use std::sync::Arc;
use std::time::Duration;

use neha::time::Timestamp;
use neha_record::store::{RecordBackend, StoreError};
use tokio::sync::broadcast;

use crate::config::{COMMAND_TTL_DAYS, EVENT_RETENTION_MIN_EVENTS, EventRetentionPolicy};
use crate::server::SpaceServer;

/// Maintenance cadence in production.
const RETENTION_INTERVAL: Duration = Duration::from_secs(3_600);

/// Base delay before the first maintenance pass after a Space opens.
const INITIAL_DELAY: Duration = Duration::from_secs(60);

/// Deterministic per-Space jitter ceiling added to [`INITIAL_DELAY`].
const INITIAL_JITTER_SECS: u64 = 30;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RetentionTick {
    Continue,
    Stop,
}

fn initial_delay_for_space(space_id: Option<&str>) -> Duration {
    let jitter = space_id
        .map(|id| {
            id.bytes().fold(0_u64, |acc, b| {
                acc.wrapping_mul(31).wrapping_add(u64::from(b))
            }) % INITIAL_JITTER_SECS
        })
        .unwrap_or(0);
    INITIAL_DELAY + Duration::from_secs(jitter)
}

/// Runs one bounded maintenance pass (`events` retention + `commands` 7-day TTL).
pub(crate) async fn run_once(
    store: &dyn RecordBackend,
    policy: EventRetentionPolicy,
    now: Timestamp,
) -> RetentionTick {
    if policy.is_active() {
        match store
            .prune_events(policy.retention_days, EVENT_RETENTION_MIN_EVENTS, now)
            .await
        {
            Ok(report) => {
                if report.deleted_events > 0 {
                    tracing::info!(
                        target: "neha::store",
                        event = "retention.events_pruned",
                        floor_seq = report.floor_seq.as_i64(),
                        deleted = report.deleted_events,
                        retention_days = policy.retention_days,
                        "pruned historical Space events within retention bounds"
                    );
                }
            }
            Err(StoreError::Closed | StoreError::AlreadyOwned | StoreError::WriterGone) => {
                return RetentionTick::Stop;
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::store",
                    event = "retention.events_prune_failed",
                    error = %error,
                    "bounded Space events retention pass failed; will retry on next interval"
                );
            }
        }
    }

    match store.prune_expired_commands(COMMAND_TTL_DAYS, now).await {
        Ok(deleted) => {
            if deleted > 0 {
                tracing::info!(
                    target: "neha::store",
                    event = "retention.commands_pruned",
                    deleted,
                    ttl_days = COMMAND_TTL_DAYS,
                    "pruned expired settled command receipts"
                );
            }
        }
        Err(StoreError::Closed | StoreError::AlreadyOwned | StoreError::WriterGone) => {
            return RetentionTick::Stop;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::store",
                event = "retention.commands_prune_failed",
                error = %error,
                "command receipt TTL cleanup failed; will retry on next interval"
            );
        }
    }

    RetentionTick::Continue
}

/// Spawns the periodic retention task for one live Space.
pub(crate) fn spawn(
    server: Arc<SpaceServer>,
    mut stopping: broadcast::Receiver<()>,
) -> tokio::task::JoinHandle<()> {
    let policy = server.event_retention_policy;
    let initial_delay = initial_delay_for_space(Some(server.plane.space_id.as_str()));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + initial_delay,
            RETENTION_INTERVAL,
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => break,
                _ = ticker.tick() => {
                    if server.is_closed() {
                        break;
                    }
                    let now = server.expiry.clock().now();
                    if run_once(server.store.as_ref(), policy, now).await == RetentionTick::Stop {
                        break;
                    }
                }
            }
        }
    })
}
