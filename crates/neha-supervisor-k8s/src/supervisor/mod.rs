//! Kubernetes resource lifecycle and durable epoch fencing.
//!
//! Every mutating HTTP operation first compares `X-Neha-Epoch` with the
//! Per-Worker PVC and per-Space ConfigMap. The process serializes operations
//! per Space. Single-active overlays run one Supervisor replica and recreate
//! it rather than overlap; the Cluster overlay runs two replicas with the
//! Lease-based Leader election, where only the ready Leader issues writes and
//! every write is fenced by its live generation. Absent resources are created
//! with create-only semantics. Existing resources are updated only with their
//! observed `resourceVersion`, and deletes carry the observed `uid` and
//! `resourceVersion` as preconditions.
//!
//! `keep_data=true` retains PVCs until an explicit purge. The Space control
//! plane owns the seven-day retention policy; this process never expires PVCs.
//! A purge leaves a small epoch ConfigMap tombstone (`neha.purged=true`) so a
//! delayed create cannot rebuild a purged Space. Deterministic resource names,
//! create-only writes, and CAS generations let a new process reconcile writes
//! that were still in flight when the previous process exited.
//!
//! A write intent is timestamped immediately before its POST. Its configurable
//! window defaults to 60 seconds: the deployment must bound apiserver request
//! processing to 50 seconds, 5 seconds cover clock margin across NTP-synchronized
//! nodes, and 5 seconds cover intent preparation. Preparation renews the Unix
//! timestamp when its elapsed time would leave less than the apiserver bound
//! plus margin; exhausting the bounded retries returns 503 without a POST. A
//! POST that lands after the window remains a documented residual risk.
//! Because Unix seconds truncate, both request resolution and periodic cleanup
//! expire an intent only when its integer age is strictly greater than the window.
//!
//! Archive and restore are separate asynchronous routes, so an older Supervisor
//! answers them with 404 instead of silently ignoring restore-only fields. The
//! PVC records the accepted generation and the in-flight intent; the transfer
//! Job name carries the generation. `GET /archive|restore` reports `none` when
//! no generation was recorded, `running` while the Job is not terminal,
//! `complete` when the Job completed (for archive, only with a valid
//! termination-log digest and byte count), and `failed` for a failed Job, a
//! completed archive without usable metadata, or a recorded generation whose
//! Job disappeared. A transfer Job keeps its Job and Pod after finishing so the
//! status stays readable, while its short-lived credential Secret is deleted as
//! soon as the Job is terminal and its orphaned generational leftovers are
//! garbage-collected by reconciliation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{ConfigMap, PersistentVolumeClaim, Pod, Secret};
use kube::api::Api;
use neha::cluster::admission::{WorkerAdmissionQueue, WorkerKey};
use tokio::sync::OwnedMutexGuard;

use crate::cache::ReflectorCache;
use crate::config::{APISERVER_REQUEST_TIMEOUT_SECS, Config};
use crate::error::Error;
use crate::leader::LeaderRuntime;
use crate::transfer::{ARCHIVE_INTENT_ANNOTATION, RESTORE_INTENT_ANNOTATION};

const EPOCH_ANNOTATION: &str = "neha.epoch";
const IMAGE_ANNOTATION: &str = "neha.image";
const PUBLIC_HOST_ANNOTATION: &str = "neha.public-host";
const WORKER_LABEL: &str = "neha.worker";
const COMPUTER_LABEL: &str = "neha.computer";
const SPACE_LABEL: &str = "neha.space_id";
const PURGED_DATA_KEY: &str = "neha.purged";
const RESET_STATE_ANNOTATION: &str = "neha.reset-state";
const RESET_GENERATION_ANNOTATION: &str = "neha.reset-generation";
const RESET_GENERATION_LABEL: &str = "neha.reset-generation";
const START_INTENT_ANNOTATION: &str = "neha.start-intent";
const RESET_INTENT_ANNOTATION: &str = "neha.reset-intent";
const INTENT_LABEL: &str = "neha.has-intent";
const PURGE_PENDING_LABEL: &str = "neha.purge-pending";
const PURGED_CLEANED_DATA_KEY: &str = "neha.purged-cleaned";
const PURGED_AT_DATA_KEY: &str = "neha.purged-at";
const EPOCH_ATTEMPTS: usize = 8;
/// Every PVC intent annotation; the intent label stays while any one exists.
const INTENT_ANNOTATIONS: [&str; 4] = [
    START_INTENT_ANNOTATION,
    RESET_INTENT_ANNOTATION,
    ARCHIVE_INTENT_ANNOTATION,
    RESTORE_INTENT_ANNOTATION,
];
/// Transfer Job CPU request.
const TRANSFER_CPU_REQUEST: &str = "100m";
/// Transfer Job CPU limit.
const TRANSFER_CPU_LIMIT: &str = "1";
/// Transfer Job memory request.
const TRANSFER_MEMORY_REQUEST: &str = "128Mi";
/// Transfer Job memory limit.
const TRANSFER_MEMORY_LIMIT: &str = "1Gi";
/// Transfer Job ephemeral-storage request.
const TRANSFER_EPHEMERAL_STORAGE_REQUEST: &str = "128Mi";
/// Transfer Job ephemeral-storage limit (the LimitRange ceiling).
const TRANSFER_EPHEMERAL_STORAGE_LIMIT: &str = "1Gi";

/// Whether a managed resource belongs to a Worker or to a Workspace transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ManagedRole {
    Worker,
    Transfer,
}
/// The request budget shared by HTTP handlers and internal release waits.
pub const REQUEST_BUDGET: Duration = Duration::from_secs(9);
/// Upper bound for establishing one authoritative Kubernetes connection.
pub const APISERVER_CONNECT_TIMEOUT_SECS: u64 = 10;
/// Upper bound for writing one authoritative Kubernetes request.
pub const APISERVER_WRITE_TIMEOUT_SECS: u64 = 20;
/// Upper bound for waiting for one authoritative Kubernetes response.
pub const APISERVER_READ_TIMEOUT_SECS: u64 = 20;
/// The single-replica and Leader reconciliation period.
pub const RECONCILE_INTERVAL_SECS: u64 = 60;
/// Creation grace for a transfer credential Secret with no matching Job in a
/// reconcile snapshot.
///
/// Two reconciliation periods cover the window where a concurrent archive or
/// restore POST created the Secret after the pass's Jobs LIST snapshot (and
/// possibly already cleared its intent) but the new Job has not appeared in
/// that older snapshot. A candidate younger than this grace is kept until the
/// next pass; before any older candidate is deleted, the pass also consults a
/// fresh Jobs label LIST.
pub const TRANSFER_SECRET_CREATION_GRACE_SECONDS: u64 = 2 * RECONCILE_INTERVAL_SECS;
/// Time a purge tombstone must age before it may be marked cleaned.
///
/// It must exceed the authoritative request bound (connect + write + read =
/// 50 seconds, matching [`APISERVER_REQUEST_TIMEOUT_SECS`]) plus a 10 second
/// clock/scheduling margin, and cover at least one reconciliation period. Any
/// old Leader's in-flight create has landed or failed by then, so the final
/// empty confirmation cannot race it.
pub const PURGE_QUIESCENCE_SECONDS: u64 = 60;
const _: () = assert!(
    APISERVER_CONNECT_TIMEOUT_SECS + APISERVER_WRITE_TIMEOUT_SECS + APISERVER_READ_TIMEOUT_SECS
        <= APISERVER_REQUEST_TIMEOUT_SECS
);
const _: () = assert!(PURGE_QUIESCENCE_SECONDS >= APISERVER_REQUEST_TIMEOUT_SECS + 10);
const _: () = assert!(PURGE_QUIESCENCE_SECONDS >= RECONCILE_INTERVAL_SECS);
const _: () = assert!(TRANSFER_SECRET_CREATION_GRACE_SECONDS >= RECONCILE_INTERVAL_SECS);

/// The Kubernetes-backed Supervisor.
#[derive(Clone)]
pub struct Supervisor {
    config: Config,
    unix_clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    pods: Api<Pod>,
    pvcs: Api<PersistentVolumeClaim>,
    secrets: Api<Secret>,
    jobs: Api<Job>,
    config_maps: Api<ConfigMap>,
    cache: Arc<ReflectorCache>,
    admission: Arc<Mutex<WorkerAdmissionQueue>>,
    /// Worker Pods this process created or adopted, with when the record was
    /// made, until the Pod reflector sees them or the record expires.
    pending_observed: Arc<Mutex<HashMap<WorkerKey, Instant>>>,
    /// The last active Worker count observed from a synced Pod reflector.
    last_known_active: Arc<AtomicUsize>,
    /// Whether the last synced Pod observation included an unschedulable Pod.
    last_known_unschedulable: Arc<AtomicBool>,
    locks: Arc<SpaceLocks>,
    leader: Arc<LeaderRuntime>,
}

/// The per-Space operation locks.
///
/// Entries hold only a weak reference to their mutex, so a Space that is not
/// currently being served leaves nothing behind; the next acquisition prunes
/// the entries whose guard was released. This keeps a long-running Supervisor
/// from accumulating one map entry per Space it has ever touched.
#[derive(Default)]
struct SpaceLocks {
    locks: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl SpaceLocks {
    async fn lock(&self, key: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().expect("Supervisor lock map");
            locks.retain(|_, lock| lock.strong_count() > 0);
            match locks.get(key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(tokio::sync::Mutex::new(()));
                    locks.insert(key.to_owned(), Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.locks.lock().expect("Supervisor lock map").len()
    }
}

impl Supervisor {
    async fn lock_space(&self, space_id: Option<&str>) -> OwnedMutexGuard<()> {
        self.locks.lock(space_id.unwrap_or_default()).await
    }

    /// Refuses a Worker image override the operator has not allowlisted.
    ///
    /// Called by every entry point that selects a Worker image, before it
    /// creates or mutates Kubernetes resources. The configured default image
    /// is always trusted.
    pub(super) fn check_worker_image(&self, requested: Option<&str>) -> Result<(), Error> {
        self.config
            .worker_image_allowlist
            .check(self.config.worker_image(), requested)
            .map_err(|error| Error::BadRequest(error.to_string()))
    }
}

mod api;
mod capacity;
mod fencing;
mod hold;
mod intents;
mod lifecycle;
mod manifests;
mod naming;
mod observed;
mod reconcile;
mod reset;
mod resources;
mod transfer;
mod workers;

pub use capacity::StartWorkerOutcome;

#[cfg(test)]
mod tests;
