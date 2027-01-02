//! Periodic bounded retention for historical `events` rows, 7-day `commands`
//! idempotency receipts, 7-day external-channel inbound receipts, expired
//! temporary Bot chat links, and thumbnail caches.
//!
//! Runs inside each live Space runtime (standalone and clustered) with an
//! initial offset + deterministic jitter so Space cold-wake bursts and
//! multi-Space Cluster Pods never stampede maintenance writes simultaneously.

use std::sync::Arc;
use std::time::Duration;

use neha::time::Timestamp;
use neha_blob::blobs::DerivedKind;
use neha_record::store::{ProjectedStore, StoreError};
use tokio::sync::broadcast;

use crate::commands::bot_temp_chat_link::sweep_expired_temp_chat_links;
use crate::commands::plane::CommandPlane;
use crate::config::{
    CHANNEL_INBOUND_TTL_DAYS, COMMAND_TTL_DAYS, EVENT_RETENTION_MIN_EVENTS, EventRetentionPolicy,
};

/// Maintenance cadence in production.
const RETENTION_INTERVAL: Duration = Duration::from_secs(3_600);

/// Base delay before the first maintenance pass after a Space opens.
const INITIAL_DELAY: Duration = Duration::from_secs(60);

/// Deterministic per-Space jitter ceiling added to [`INITIAL_DELAY`].
const INITIAL_JITTER_SECS: u64 = 30;

/// How often one live Space prunes old rebuildable thumbnails. This stays at
/// least a full day so S3 LIST/DELETE traffic per Space is strictly bounded.
const DERIVED_THUMB_PRUNE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// How old a derived thumbnail must be before maintenance may evict it. A
/// rebuildable display cache keeps a month so abandoned thumbnails are
/// reclaimed without making actively viewed images rebuild every day.
const DERIVED_THUMB_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The most derived thumbnails one maintenance pass deletes.
const DERIVED_THUMB_PRUNE_MAX: usize = 256;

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

/// Runs one bounded maintenance pass (`events` retention, `commands` and
/// channel inbound receipt 7-day TTLs, and expired temporary chat link
/// reclamation).
pub(crate) async fn run_once(
    plane: &CommandPlane,
    policy: EventRetentionPolicy,
    now: Timestamp,
) -> RetentionTick {
    let store: &ProjectedStore = plane.store.as_ref();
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

    match store
        .prune_expired_channel_inbound(CHANNEL_INBOUND_TTL_DAYS, now)
        .await
    {
        Ok(deleted) => {
            if deleted > 0 {
                tracing::info!(
                    target: "neha::store",
                    event = "retention.channel_inbound_pruned",
                    deleted,
                    ttl_days = CHANNEL_INBOUND_TTL_DAYS,
                    "pruned expired external-channel inbound receipts"
                );
            }
        }
        Err(StoreError::Closed | StoreError::AlreadyOwned | StoreError::WriterGone) => {
            return RetentionTick::Stop;
        }
        Err(error) => {
            tracing::warn!(
                target: "neha::store",
                event = "retention.channel_inbound_prune_failed",
                error = %error,
                "channel inbound receipt TTL cleanup failed; will retry on next interval"
            );
        }
    }

    let reclaimed = sweep_expired_temp_chat_links(plane, now).await;
    if reclaimed > 0 {
        tracing::info!(
            target: "neha::space",
            event = "temp_chat.expired_reclaimed",
            reclaimed,
            "reclaimed expired temporary chat link blobs and sealed secrets"
        );
    }

    RetentionTick::Continue
}

/// Spawns the periodic retention task for one live Space.
pub(crate) fn spawn(
    plane: Arc<CommandPlane>,
    policy: EventRetentionPolicy,
    mut stopping: broadcast::Receiver<()>,
) -> tokio::task::JoinHandle<()> {
    let initial_delay = initial_delay_for_space(Some(plane.space_id.as_str()));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval_at(
            tokio::time::Instant::now() + initial_delay,
            RETENTION_INTERVAL,
        );
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_derived_prune: Option<tokio::time::Instant> = None;
        let mut thumb_cursor: Option<String> = None;
        loop {
            tokio::select! {
                biased;
                _ = stopping.recv() => break,
                _ = ticker.tick() => {
                    if plane.is_closed() {
                        break;
                    }
                    let now = plane.expiry.clock().now();
                    if run_once(plane.as_ref(), policy, now).await == RetentionTick::Stop {
                        break;
                    }
                    if plane.is_closed() {
                        break;
                    }
                    let prune_due = last_derived_prune
                        .is_none_or(|last| last.elapsed() >= DERIVED_THUMB_PRUNE_INTERVAL);
                    if prune_due {
                        last_derived_prune = Some(tokio::time::Instant::now());
                        let max_age_micros = i64::try_from(DERIVED_THUMB_MAX_AGE.as_micros())
                            .unwrap_or(i64::MAX);
                        let cutoff_micros = now.as_microseconds().saturating_sub(max_age_micros);
                        // Thumbnails are keyed by File digest, not File id, and an
                        // active Space never deletes File bytes, so old cache
                        // objects are evicted here and Space purge removes the rest.
                        match plane
                            .blobs
                            .prune_derived_older_than(
                                DerivedKind::ImageThumb,
                                cutoff_micros,
                                DERIVED_THUMB_PRUNE_MAX,
                                &mut thumb_cursor,
                            )
                            .await
                        {
                            Ok(deleted) => {
                                if deleted > 0 {
                                    tracing::info!(
                                        target: "neha::blob",
                                        event = "derived.thumbnails_pruned",
                                        deleted,
                                        max_objects = DERIVED_THUMB_PRUNE_MAX,
                                        "pruned old rebuildable derived thumbnails"
                                    );
                                }
                            }
                            Err(error) => tracing::warn!(
                                target: "neha::blob",
                                event = "derived.thumbnail_prune_failed",
                                error_kind = error.kind(),
                                "derived thumbnail cache prune failed; will retry on the next maintenance interval"
                            ),
                        }
                    }
                }
            }
        }
    })
}
