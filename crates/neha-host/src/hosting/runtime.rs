//! Hosting runtime lifecycle: create, rename, delete, restore, freeze, purge,
//! and the open/stop path that owns a Space's runtime.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use neha::cluster::GATEWAY_SIGNATURE_HEADER;
use neha::id::Id;
use neha::time::Timestamp;

use super::seam::{self, SpaceControl};
use super::*;
#[cfg(any(test, feature = "test-support"))]
use neha_space::server::SpaceServer;
use neha_space::server::{DelegatedIdentity, DelegatedSignIn, ServerError, SessionAuthority};

/// How a stopping deployment releases the Spaces it still holds.
#[derive(Clone, Copy, Debug)]
pub struct DrainPolicy {
    /// The longest one Space waits for its active Runs to reach a safe point.
    /// `None` stops without waiting, as a Local desktop does.
    budget: Option<Duration>,
    /// Whether another Pod serves the Space after this one stops. A Cluster
    /// handoff has a successor Owner; a Standalone stop does not.
    handoff: bool,
}

impl DrainPolicy {
    /// Hosted deployments wait one Model attempt for active work to settle.
    ///
    /// Neha does not stream replies, so a safe point is one finished attempt
    /// or Action, and no complete Step can be bounded by anything shorter.
    /// `handoff` marks a Cluster deployment whose successor Owner claims the
    /// Space; without one, Hosted Workers must stop in this process.
    pub fn graceful(handoff: bool) -> Self {
        Self {
            budget: Some(neha_space::model::MODEL_ATTEMPT_TIMEOUT),
            handoff,
        }
    }

    /// Local desktops stop at once: the process is the whole deployment.
    pub fn immediate() -> Self {
        Self {
            budget: None,
            handoff: false,
        }
    }

    /// Returns how one Space unloads, when the deployment waits for a safe
    /// point.
    fn drain(&self) -> Option<SpaceDrain> {
        self.budget.map(|budget| {
            if self.handoff {
                SpaceDrain::handoff(budget)
            } else {
                SpaceDrain::restart(budget)
            }
        })
    }
}

/// How a stopping Pod unloads one Space.
#[derive(Clone, Copy, Debug)]
pub(super) struct SpaceDrain {
    /// The safe-point wait for active Runs.
    budget: Duration,
    /// Whether a successor Owner serves the Space after this Pod stops.
    handoff: bool,
}

impl SpaceDrain {
    /// A Cluster handoff: a successor Owner claims the Space.
    pub(super) fn handoff(budget: Duration) -> Self {
        Self {
            budget,
            handoff: true,
        }
    }

    /// A Standalone stop with no successor: Hosted Workers stop here.
    pub(super) fn restart(budget: Duration) -> Self {
        Self {
            budget,
            handoff: false,
        }
    }
}

/// How many Spaces one stopping Pod releases at the same time.
const DRAIN_CONCURRENCY: usize = 16;

/// How long a stopping listener may take to finish short in-flight HTTP.
const LISTENER_GRACE: Duration = Duration::from_secs(5);

/// How long a draining Space waits for accepted WebSocket handlers to finish
/// flushing their `1012` close frame before the runtime drops.
const SOCKET_CLOSE_GRACE: Duration = Duration::from_secs(3);

/// How long shutdown waits for outbound handoff wake requests to finish.
/// Each wake request carries a 2-second HTTP timeout, so this caps the batch.
const HANDOFF_WAKE_GRACE: Duration = Duration::from_secs(3);

/// Records the last steps of a handoff so tests can assert their order.
#[cfg(test)]
static DRAIN_STEPS: std::sync::Mutex<Vec<(Id, &'static str)>> = std::sync::Mutex::new(Vec::new());

/// Records the pre-work steps of one Space open for drain-race tests.
#[cfg(test)]
static OPEN_STEPS: std::sync::Mutex<Vec<(Id, &'static str)>> = std::sync::Mutex::new(Vec::new());

/// One installed pause: the first notification is reached, the second releases.
#[cfg(test)]
type OpenGatePause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

/// Pauses the next open after its lease is acquired and before recovery.
#[cfg(test)]
static OPEN_RECOVERY_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenGatePause>>> =
    std::sync::Mutex::new(None);

/// Records one handoff step for `id`.
#[cfg(test)]
fn record_drain_step(id: Id, step: &'static str) {
    DRAIN_STEPS
        .lock()
        .expect("the drain step trace")
        .push((id, step));
}

/// Returns the handoff steps recorded for one Space, in order, and clears them.
#[cfg(test)]
fn drain_steps_for_test(id: Id) -> Vec<&'static str> {
    let mut steps = DRAIN_STEPS.lock().expect("the drain step trace");
    let taken = steps
        .iter()
        .filter(|(space, _)| *space == id)
        .map(|(_, step)| *step)
        .collect();
    steps.retain(|(space, _)| *space != id);
    taken
}

/// Records one pre-work open step for `id`.
#[cfg(test)]
fn record_open_step(id: Id, step: &'static str) {
    OPEN_STEPS
        .lock()
        .expect("the open step trace")
        .push((id, step));
}

/// Returns the pre-work open steps recorded for one Space, in order.
#[cfg(test)]
fn open_steps_for_test(id: Id) -> Vec<&'static str> {
    let mut steps = OPEN_STEPS.lock().expect("the open step trace");
    let taken = steps
        .iter()
        .filter(|(space, _)| *space == id)
        .map(|(_, step)| *step)
        .collect();
    steps.retain(|(space, _)| *space != id);
    taken
}

/// Pauses the next open after its lease is acquired and before recovery.
#[cfg(test)]
fn pause_before_recovery_for_test(id: Id) -> OpenGatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    OPEN_RECOVERY_PAUSES
        .lock()
        .expect("the recovery pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(id, pause.clone());
    pause
}

/// Pauses the next admitted open before it registers in `opening`.
#[cfg(test)]
static OPENING_ADMISSION_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenGatePause>>> =
    std::sync::Mutex::new(None);

/// Pauses the next admitted open before it registers in `opening`.
#[cfg(test)]
fn pause_opening_admission_for_test(id: Id) -> OpenGatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    OPENING_ADMISSION_PAUSES
        .lock()
        .expect("the admission pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(id, pause.clone());
    pause
}

/// Pauses the next open after platform startup and before the queue wake.
#[cfg(test)]
static OPEN_PUBLISH_PAUSES: std::sync::Mutex<Option<HashMap<Id, OpenGatePause>>> =
    std::sync::Mutex::new(None);

/// Pauses the next open after platform startup and before the queue wake.
#[cfg(test)]
fn pause_before_publish_for_test(id: Id) -> OpenGatePause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    OPEN_PUBLISH_PAUSES
        .lock()
        .expect("the publish pause lock")
        .get_or_insert_with(HashMap::new)
        .insert(id, pause.clone());
    pause
}

/// Pauses the next open after platform startup and before the queue wake.
#[cfg(test)]
async fn pause_before_publish(id: Id) {
    let pause = OPEN_PUBLISH_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses the next admitted open before its `opening` registration.
#[cfg(test)]
async fn pause_opening_admission(id: Id) {
    let pause = OPENING_ADMISSION_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses the next open before its recovery starts, when a test asked to.
#[cfg(test)]
async fn pause_before_recovery(id: Id) {
    let pause = OPEN_RECOVERY_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

impl DeploymentRuntime {
    /// Runs one cross-process singleton maintenance round and reports whether
    /// this Pod acquired the maintenance lock and ran it.
    pub(super) async fn maintenance_round(self: &Arc<Self>) -> Result<bool, HostingError> {
        // Drain this process's failed post-Record directory syncs first so
        // every Pod self-heals its own failed role/transfer syncs even when
        // another Pod holds the cross-process maintenance lease.
        self.retry_pending_directory_syncs().await;
        if self.role == Role::Host {
            return Ok(false);
        }
        let Some(_lease) = self.cp.store.try_maintenance_lock().await? else {
            return Ok(false);
        };
        self.cp
            .auth_state
            .sweep()
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        self.retry_pending_worker_cleanups().await?;
        self.retry_pending_member_cleanups().await?;
        self.reconcile_drifted_space_directories().await;
        self.purge_expired_spaces().await?;
        Ok(true)
    }

    /// Creates one Space and its owner Membership.
    pub async fn create_space(
        self: &Arc<Self>,
        owner: &HostAccount,
        name: &str,
        address: Option<&str>,
    ) -> Result<HostSpace, HostingError> {
        self.cp.reject_single_origin_mutation()?;
        self.create_space_inner(owner, name, address, false).await
    }

    pub(super) async fn create_space_inner(
        self: &Arc<Self>,
        owner: &HostAccount,
        name: &str,
        address: Option<&str>,
        single_default: bool,
    ) -> Result<HostSpace, HostingError> {
        // On multi-Space deployments, reconcile only active Spaces this
        // Account currently owns so an ex-Owner who transferred away a Space
        // (even on a stateless Host Pod) gets accurate Space quota without
        // touching other tenants.
        if !single_default && !self.cp.single_origin() {
            let mut active_owned: Vec<HostSpace> = self
                .cp
                .store
                .spaces_for_owner(owner.id)
                .await?
                .into_iter()
                .filter(|owned| owned.status == "active")
                .collect();
            self.sync_spaces_batch(&mut active_owned).await?;
        }
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(HostingError::Message(
                "a Space name is 1 to 64 characters".to_owned(),
            ));
        }
        let address = match address {
            Some(address) => validate(address).map_err(HostingError::Message)?,
            None => {
                let known = self.cp.store.addresses().await?;
                address::suggest(name, |candidate| {
                    known.iter().any(|address| address == candidate)
                })
            }
        };
        let id = Id::new();
        let space = self
            .cp
            .store
            .reserve_space(
                id,
                &address,
                name,
                owner.id,
                owner.space_quota,
                self.max_spaces,
            )
            .await?;
        #[cfg(any(test, feature = "test-support"))]
        if single_default {
            self.pause_default_reservation().await;
        }
        if self.role == Role::Host && self.cp.proxy.deployment().is_cluster() {
            self.finish_cold_space(&space, owner).await?;
            return self
                .cp
                .store
                .space(id)
                .await?
                .ok_or(HostingError::NotFound("no such Space"));
        }
        let path = self.space_path(id);
        let existed = path.exists();
        match self.open_space(&space).await {
            Ok(runtime) => {
                let mut spaces = self.spaces.lock().await;
                // Creation bypasses the routing admission: a stop that began
                // during the open must refuse this runtime instead of
                // publishing it after shutdown snapshotted the serving map.
                if let Some(error) = self.stopped_opening() {
                    drop(spaces);
                    self.abort_stopped_hosted(id, &runtime).await;
                    if !single_default {
                        let _ = self.cp.store.forget_space(id).await;
                        if !existed {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                    return Err(error);
                }
                if let Err(error) = self.cp.store.activate_space(id).await {
                    drop(spaces);
                    runtime.abort().await;
                    if !single_default {
                        let _ = self.cp.store.forget_space(id).await;
                        if !existed {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                    return Err(error.into());
                }
                spaces.insert(id, runtime);
                drop(spaces);
                if !single_default
                    && self.cp.config.multi_space
                    && (!self.cp.verification_required() || owner.email_verified)
                    && let Err(error) = self.cp.store.grant_initial_credit_once(owner.id, id).await
                {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.billing.initial_credit_failed",
                        space = %id,
                        owner = %owner.id,
                        error = %error,
                        "could not grant one-time initial Deployment credit to the new Space"
                    );
                }
                let mut space = space;
                space.status = "active".to_owned();
                Ok(space)
            }
            Err(error) => {
                if !single_default {
                    let _ = self.cp.store.forget_space(id).await;
                    if !existed {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                }
                Err(error)
            }
        }
    }

    /// Finishes cold bootstrap without opening a Space runtime. A retry after
    /// another Host committed the Record only needs to activate the Host row.
    pub(super) async fn finish_cold_space(
        &self,
        space: &HostSpace,
        owner: &HostAccount,
    ) -> Result<(), HostingError> {
        let _provisioning = self.cp.store.lock_space_directory(space.id).await?;
        let subject = self.cp.subject(space.id, owner.id);
        self.cp
            .space_backend
            .provision_cold(space.id, &subject, &owner.display_name)
            .await?;
        #[cfg(any(test, feature = "test-support"))]
        pause_cold_provision(space.id).await;
        let directory = self.cp.space_backend.read_directory(space.id).await?;
        let owner_id = directory.accounts.get(&subject).copied();
        if !owner_id.is_some_and(|owner| {
            directory
                .roles
                .iter()
                .any(|(user, role)| *user == owner && role.owns())
        }) {
            return Err(HostingError::Unavailable(
                "the cold Space Owner join is incomplete".to_owned(),
            ));
        }
        self.cp.store.activate_space(space.id).await?;
        if self.cp.config.multi_space
            && (!self.cp.verification_required() || owner.email_verified)
            && let Err(error) = self
                .cp
                .store
                .grant_initial_credit_once(owner.id, space.id)
                .await
        {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.billing.initial_credit_failed",
                space = %space.id,
                owner = %owner.id,
                error = %error,
                "could not grant one-time initial Deployment credit to the cold Space"
            );
        }
        Ok(())
    }

    /// Makes the host directory current for one management action, using an
    /// already-open local runtime when present and falling back to the offline
    /// Space backend otherwise.
    pub(super) async fn refresh_directory_for(
        &self,
        space: &HostSpace,
    ) -> Result<(), HostingError> {
        self.sync_space(space).await
    }

    /// Renames one Space the account owns.
    pub async fn rename_space(
        self: &Arc<Self>,
        account: &HostAccount,
        id: Id,
        name: &str,
    ) -> Result<(), HostingError> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(HostingError::Message(
                "a Space name is 1 to 64 characters".to_owned(),
            ));
        }
        let space = self
            .cp
            .store
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status != "deleted")
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.refresh_directory_for(&space).await?;
        let space = self
            .cp
            .store
            .space(id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != account.id {
            return Err(HostingError::Message("no such Space".to_owned()));
        }
        self.cp.store.rename_space(id, account.id, name).await?;
        Ok(())
    }

    /// Deletes one Space its Owner owns, then stops its runtime and workers.
    pub async fn delete_space(
        self: &Arc<Self>,
        account: &HostAccount,
        id: Id,
        confirm_name: &str,
    ) -> Result<HostSpace, HostingError> {
        self.cp.reject_single_origin_mutation()?;
        let space = self
            .cp
            .store
            .space(id)
            .await?
            .filter(|space| {
                space.deleted_at.is_none() && matches!(space.status.as_str(), "active" | "disabled")
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.refresh_directory_for(&space).await?;
        let space = self
            .cp
            .store
            .space(id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != account.id {
            return Err(HostingError::NotFound("no such Space"));
        }
        if confirm_name.is_empty() {
            return Err(HostingError::ConfirmationMismatch);
        }
        let lifecycle = self.restore_lifecycle_lock(id).await;
        let _lifecycle = lifecycle.lock().await;
        let _space = self.cp.space_change_lock(id).await?;

        let deleted = self
            .cp
            .store
            .delete_space(
                id,
                account.id,
                confirm_name,
                Timestamp::now().as_microseconds(),
            )
            .await?;
        #[cfg(not(feature = "postgres"))]
        let target = control::Owner::Local { epoch: 0 };
        #[cfg(feature = "postgres")]
        let target = if self.cp.proxy.deployment().is_cluster() {
            self.owner(id).await?
        } else {
            control::Owner::Local { epoch: 0 }
        };
        let epoch = self.fence_space_with_worker_cleanup(id, true).await?;
        if self.cp.proxy.deployment().is_cluster() {
            if let Err(error) = self
                .deliver_control_to(
                    control::ControlRequest::Delete {
                        space_id: id,
                        epoch,
                    },
                    match target {
                        control::Owner::Local { .. } => control::Owner::Local { epoch },
                        target => target,
                    },
                    true,
                )
                .await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.delete_control_failed",
                    space = %id,
                    error = %error,
                    "a deleted Space's Owner notification will be retried"
                );
            }
        } else {
            if let Err(error) = self.stop_space_workers_at(id, true, epoch).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.delete_workers_failed",
                    space = %id,
                    error = %error,
                    "a deleted Space could not stop every worker; their cleanup will be retried"
                );
            }
            self.stop_space_runtime(id).await;
        }
        Ok(deleted)
    }

    /// Serializes restores of one Space without retaining arbitrary identifiers.
    pub(super) async fn restore_lifecycle_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.restores.lock().await;
        if let Some(lock) = locks.get(&space_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(space_id, Arc::downgrade(&lock));
        lock
    }

    /// Restores a retained deleted Space without starting its runtime.
    ///
    /// Serializing restores per Space prevents a late second cleanup from
    /// deleting credentials issued after the first restore. Old credentials
    /// are cleared before the row becomes active, so every cleanup failure
    /// leaves the Space deleted and safe to retry.
    pub async fn restore_deleted_space(
        self: &Arc<Self>,
        operator: &HostAccount,
        id: Id,
    ) -> Result<HostSpace, HostingError> {
        self.cp
            .require_fresh_operator(operator, "only an Operator can restore Spaces")
            .await?;
        self.cp.reject_single_origin_mutation()?;
        let restoring = self.restore_lifecycle_lock(id).await;
        let _restoring = restoring.lock().await;
        let _space = self.cp.space_change_lock(id).await?;

        let now = Timestamp::now().as_microseconds();
        let retention = i64::try_from(SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
        self.cp
            .store
            .space(id)
            .await?
            .filter(|space| {
                space.status == "deleted"
                    && space
                        .deleted_at
                        .is_some_and(|at| at > now.saturating_sub(retention))
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        if !self.cp.space_backend.directory_available(id).await? {
            return Err(HostingError::NotFound(
                "the deleted Space directory is unavailable",
            ));
        }

        self.stop_space_runtime(id).await;
        let epoch = match self.cp.space_backend.prepare_restore(id).await {
            Ok(epoch) => epoch,
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.restore_credentials_failed",
                    space = %id,
                    error = %error,
                    "the Space remains deleted; restoring can be retried"
                );
                return Err(HostingError::RestoreIncomplete);
            }
        };
        let cleanup = async {
            self.stop_space_workers_for_control(id, true, epoch).await?;
            Ok::<(), HostingError>(())
        }
        .await;
        if let Err(error) = cleanup {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.restore_credentials_failed",
                space = %id,
                error = %error,
                "the Space remains deleted; restoring can be retried"
            );
            return Err(HostingError::RestoreIncomplete);
        }
        let restored = self
            .cp
            .store
            .restore_deleted_space(id)
            .await
            .map_err(|error| {
                if matches!(error, HostError::SpaceNotFound) {
                    HostingError::NotFound("no such Space")
                } else {
                    HostingError::RestoreIncomplete
                }
            })?;
        Ok(restored)
    }

    /// Retries worker cleanup for deleted Spaces, then purges those whose
    /// cold-retention period ended. Address reservations deliberately survive
    /// the purge.
    pub async fn purge_expired_spaces(&self) -> Result<Vec<(Id, String)>, HostingError> {
        if self.role == Role::Host {
            return Err(HostingError::Unavailable(
                "a stateless Host cannot purge Space state".to_owned(),
            ));
        }
        let now = Timestamp::now().as_microseconds();
        let before =
            now.saturating_sub(i64::try_from(SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX));
        let mut failed_workers = HashSet::new();
        for space in self.cp.store.spaces_by_status("deleted").await? {
            let lifecycle = self.restore_lifecycle_lock(space.id).await;
            let _lifecycle = lifecycle.lock().await;
            let Some(current) = self.cp.store.space(space.id).await? else {
                continue;
            };
            if current.status != "deleted" {
                continue;
            }
            let expired = current.deleted_at.is_some_and(|at| at <= before);
            if !expired && let Err(error) = self.stop_space_workers(space.id, true).await {
                failed_workers.insert(space.id);
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.delete_workers_failed",
                    space = %space.id,
                    error = %error,
                    "a deleted Space could not stop every worker; their cleanup will be retried"
                );
            }
        }
        let candidates = self.cp.store.purge_deleted_spaces(before).await?;
        let mut purged = Vec::with_capacity(candidates.len());
        for (id, address) in candidates {
            if failed_workers.contains(&id) {
                continue;
            }
            let lifecycle = self.restore_lifecycle_lock(id).await;
            let _lifecycle = lifecycle.lock().await;
            let Some(current) = self.cp.store.space(id).await? else {
                continue;
            };
            if current.status != "deleted" || !current.deleted_at.is_some_and(|at| at <= before) {
                continue;
            }
            let epoch = self.fence_space(id).await?;
            if let Err(error) = self.stop_space_workers_at(id, false, epoch).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_workers_failed",
                    space = %id,
                    error = %error,
                    "an expired Space could not purge its Worker storage; its row was retained"
                );
                continue;
            }
            if let Err(error) = self.cp.space_backend.purge(id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_database_failed",
                    space = %id,
                    error = %error,
                    "a purged Space database could not be removed; its row was retained"
                );
                continue;
            }
            if let Err(error) = self.purge_space_blobs(id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_blobs_failed",
                    space = %id,
                    error_kind = error.kind(),
                    "an expired Space's File store objects could not be purged; its row was retained"
                );
                continue;
            }
            if let Err(error) = self.remove_space_directory(id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_directory_failed",
                    space = %id,
                    path = %self.space_path(id).display(),
                    error = %error,
                    "a purged Space directory could not be removed; its row was retained"
                );
                continue;
            }
            if let Err(error) = self.cp.store.delete_space_row(id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_row_failed",
                    space = %id,
                    error = %error,
                    "a purged Space row could not be deleted; it will be retried"
                );
                continue;
            }
            purged.push((id, address));
        }
        Ok(purged)
    }

    /// Removes the deployment-level objects that belong to one expired Space.
    async fn purge_space_blobs(&self, id: Id) -> Result<(), neha_space::blobs::BlobsError> {
        match &self.cp.storage {
            Storage::Local => Ok(()),
            Storage::S3(base) => neha_space::blobs::purge_s3_space(base, id).await,
        }
    }

    /// Removes one cold Space directory without following a symlink outside the
    /// Spaces root. A missing directory is already in the requested state.
    async fn remove_space_directory(&self, id: Id) -> Result<(), HostingError> {
        let spaces_root = self.cp.config.root.join("spaces");
        let path = self.space_path(id);
        if path.parent() != Some(spaces_root.as_path()) {
            return Err(HostingError::Message(
                "the Space directory is outside the Spaces root".to_owned(),
            ));
        }
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if metadata.file_type().is_symlink() {
            return Err(HostingError::Message(
                "the Space directory is a symlink".to_owned(),
            ));
        }
        let root = tokio::fs::canonicalize(&self.cp.config.root).await?;
        let spaces_root = tokio::fs::canonicalize(&spaces_root).await?;
        let canonical = tokio::fs::canonicalize(&path).await?;
        if spaces_root.parent() != Some(root.as_path())
            || canonical != spaces_root.join(id.to_string())
        {
            return Err(HostingError::Message(
                "the Space directory resolves outside the Spaces root".to_owned(),
            ));
        }
        tokio::fs::remove_dir_all(&path).await?;
        Ok(())
    }

    /// Returns the per-Space shutdown mutex that serializes every teardown of `id`.
    async fn shutdown_lock(&self, id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut shutdowns = self.shutdowns.lock().await;
        Arc::clone(
            shutdowns
                .entry(id)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Removes a Space from the serving maps and stops its runtime.
    pub(super) async fn stop_space_runtime(&self, id: Id) {
        // Freeze and delete both stop one Space; the second waits for the
        // first, so neither can answer while the other still has an open in
        // flight.
        let stopping = self.shutdown_lock(id).await;
        let _stopping = stopping.lock().await;
        // An open may already own the OnceCell. Waiting for it here means no
        // later initializer can start Runs after the delete answer.
        let opening = self.opening.lock().await.remove(&id);
        if let Some(cell) = opening
            && let Ok(runtime) = cell
                .get_or_init(|| async {
                    Err::<Arc<SpaceRuntime>, String>("the Space was deleted".to_owned())
                })
                .await
        {
            // `UnloadMode::Stop { passivate: false }` refuses new work, waits for
            // accepted socket handlers, settles billing, parks Hosted Workers,
            // and checkpoints without marking the shared Pod draining.
            let _ = runtime
                .unload(neha_space::UnloadMode::Stop { passivate: false })
                .await;
        }
        let runtime = self.spaces.lock().await.remove(&id);
        if let Some(runtime) = runtime {
            let _ = runtime
                .unload(neha_space::UnloadMode::Stop { passivate: false })
                .await;
        }
    }

    /// Stops every worker that belongs to one deleted Space.
    async fn stop_space_workers(&self, id: Id, keep_data: bool) -> Result<(), String> {
        let epoch = self
            .fence_space(id)
            .await
            .map_err(|error| error.to_string())?;
        self.stop_space_workers_at(id, keep_data, epoch).await
    }

    /// Invalidates the old owner before any lifecycle Supervisor request.
    async fn fence_space(&self, id: Id) -> Result<u64, HostingError> {
        Ok(self.cp.store.bump_space_fencing(id).await?)
    }

    /// Fences a Space and durably records the Worker cleanup it now requires.
    async fn fence_space_with_worker_cleanup(
        &self,
        id: Id,
        keep_data: bool,
    ) -> Result<u64, HostingError> {
        Ok(self
            .cp
            .store
            .bump_space_fencing_with_worker_cleanup(id, keep_data)
            .await?)
    }

    /// Retries durable Worker cleanup intents left by any Host generation.
    async fn retry_pending_worker_cleanups(&self) -> Result<(), HostingError> {
        if self.role == Role::Host {
            return Ok(());
        }
        #[cfg(not(feature = "postgres"))]
        return Ok(());
        #[cfg(feature = "postgres")]
        {
            let Some(pool) = &self.cp.cluster_pool else {
                return Ok(());
            };
            let mut spaces = self.cp.store.all_spaces().await?;
            spaces.extend(self.cp.store.deleted_spaces().await?);
            for space in spaces {
                let Some((epoch, keep_data)) =
                    neha_space::postgres::cluster::pending_worker_cleanup(pool, space.id)
                        .await
                        .map_err(|error| HostingError::Message(error.to_string()))?
                else {
                    continue;
                };
                if let Err(error) = self.stop_space_workers_at(space.id, keep_data, epoch).await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.worker_cleanup_retry_failed",
                        space = %space.id,
                        epoch,
                        error = %error,
                        "a durable Worker cleanup remains pending"
                    );
                }
            }
            Ok(())
        }
    }

    /// Clears a durable cleanup only after its exact epoch succeeded.
    async fn confirm_worker_cleanup(&self, id: Id, epoch: u64) -> Result<(), String> {
        #[cfg(not(feature = "postgres"))]
        let _ = (id, epoch);
        #[cfg(feature = "postgres")]
        if let Some(pool) = &self.cp.cluster_pool {
            neha_space::postgres::cluster::clear_worker_cleanup(pool, id, epoch)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// Stops every Worker with the epoch produced by the durable fence.
    pub(super) async fn stop_space_workers_at(
        &self,
        id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), String> {
        if self.role == Role::Host {
            return Err("a stateless Host delegates Worker cleanup to a Space Pod".to_owned());
        }
        if self.workers_disabled {
            return if self.cp.config.worker_config.is_some() {
                Err("the Worker subsystem cannot be both enabled and disabled".to_owned())
            } else {
                self.confirm_worker_cleanup(id, epoch).await
            };
        }
        let Some(config) = &self.cp.config.worker_config else {
            if self.cp.proxy.deployment().is_cluster() {
                return Err("the Worker subsystem is not configured".to_owned());
            }
            return self.confirm_worker_cleanup(id, epoch).await;
        };
        let result = neha_space::workers::stop_space_workers(
            config,
            self.shared_transport.worker_http(),
            &id.to_string(),
            keep_data,
            epoch,
        )
        .await;
        if result.is_ok() {
            self.confirm_worker_cleanup(id, epoch).await?;
        }
        result
    }

    /// Stops Workers for a durable control action without activating a Space.
    pub(super) async fn stop_space_workers_for_control(
        &self,
        id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), HostingError> {
        if self.role == Role::Host {
            let address = self.healthy_space_node().await?;
            self.post_stop_workers(&address, id, keep_data, epoch)
                .await?;
        } else {
            self.stop_space_runtime(id).await;
            self.stop_space_workers_at(id, keep_data, epoch)
                .await
                .map_err(HostingError::Unavailable)?;
        }
        Ok(())
    }

    /// Selects a live Space Pod, preferring one that is not draining.
    #[cfg(feature = "postgres")]
    async fn healthy_space_node(&self) -> Result<String, HostingError> {
        let Some(pool) = &self.cp.cluster_pool else {
            return Err(HostingError::Unavailable(
                "the Cluster has no Space membership".to_owned(),
            ));
        };
        let address: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT pod_addr FROM cluster_nodes \
             WHERE pod_addr <> '' AND last_heartbeat >= now() - interval '{} seconds' \
             ORDER BY draining ASC, pod_addr ASC LIMIT 1",
            neha::cluster::CLUSTER_LEASE_TTL_SECS,
        )))
        .fetch_optional(pool)
        .await
        .map_err(|error| {
            HostingError::Message(format!("the Space membership lookup failed: {error}"))
        })?;
        address.ok_or_else(|| {
            HostingError::Unavailable("no healthy Space Pod can stop Workers".to_owned())
        })
    }

    #[cfg(not(feature = "postgres"))]
    async fn healthy_space_node(&self) -> Result<String, HostingError> {
        Err(HostingError::Unavailable(
            "the Cluster has no Space membership".to_owned(),
        ))
    }

    /// Sends the signed, non-activating Worker cleanup request to a Space Pod.
    async fn post_stop_workers(
        &self,
        address: &str,
        space_id: Id,
        keep_data: bool,
        epoch: u64,
    ) -> Result<(), HostingError> {
        let path = format!("/internal/spaces/{space_id}/stop-workers");
        let url = reqwest::Url::parse(&format!("http://{address}{path}"))
            .map_err(|error| HostingError::Message(format!("the Space Pod address: {error}")))?;
        let host = url
            .host_str()
            .map(|host| match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            })
            .ok_or_else(|| HostingError::Message("the Space Pod URL has no host".to_owned()))?;
        let uri = path.parse::<axum::http::Uri>().map_err(|error| {
            HostingError::Message(format!("the Space Pod control path: {error}"))
        })?;
        let signature = self
            .cp
            .proxy
            .sign_internal(&axum::http::Method::POST, &uri, &host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        let response = self
            .cp
            .mail_http
            .post(url)
            .header("host", host)
            .header(GATEWAY_SIGNATURE_HEADER, signature)
            .json(&json!({"epoch": epoch, "keep_data": keep_data}))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map_err(|error| {
                HostingError::Unavailable(format!("the Space Pod Worker cleanup failed: {error}"))
            })?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(HostingError::Unavailable(format!(
                "the Space Pod Worker cleanup returned {}",
                response.status()
            )))
        }
    }

    pub(super) async fn open_space(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, HostingError> {
        if self.role == Role::Host {
            return Err(HostingError::Unavailable(
                "a stateless Host cannot open a Space runtime".to_owned(),
            ));
        }
        let space_path = self.space_path(space.id);
        if self.cp.proxy.deployment().is_cluster() {
            tokio::fs::create_dir_all(&space_path).await?;
            let deployment_config = self.cp.config.root.join("config.toml");
            if deployment_config.exists() {
                tokio::fs::copy(deployment_config, space_path.join("config.toml")).await?;
            }
        }
        let home = Home::resolve(space_path)?;
        let ticket_path = if self.cp.single_origin()
            && self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local
        {
            neha_space::ticket::path(&home)
        } else {
            None
        };
        let storage = self.cp.storage.for_space(space.id);
        let public_url = self.cp.space_origin(&space.address);
        let public_host = public_authority(&public_url)
            .unwrap_or_else(|| format!("{}.{}", space.address, self.cp.config.domain));
        let worker_config = self.cp.config.worker_config.clone().map(|config| {
            config
                .with_space(space.id.to_string())
                .with_public_host(public_host.clone())
        });
        #[cfg(feature = "postgres")]
        let cluster_node = self.cluster_node.clone();
        #[cfg(not(feature = "postgres"))]
        let cluster_node = None;
        let delegated_models = self
            .cp
            .config
            .multi_space
            .then(|| Arc::clone(self) as Arc<dyn neha_space::server::DelegatedModels>);
        // One Hosted Compute price for every Hosted deployment: the Control
        // Plane's configuration row, read through this seam. A Local
        // deployment is free and has no Control Plane row to read.
        let hosted_compute = (self.cp.proxy.deployment()
            != neha_space::config::DeploymentMode::Local)
            .then(|| Arc::clone(self) as Arc<dyn neha_space::server::HostedComputePricing>);
        #[cfg_attr(
            not(all(feature = "postgres", any(test, feature = "test-support"))),
            allow(unused_mut)
        )]
        let mut options = neha_space::server::SpaceOptions {
            home,
            ui: self.cp.config.ui.clone(),
            tool_timeout: neha_space::server::DEFAULT_TOOL_TIMEOUT,
            public_url: Some(public_url.clone()),
            // Only a Local single-Space Space answers on two origins; a
            // multi-Space deployment keeps its one public origin.
            external_origin: self
                .cp
                .single_origin()
                .then(|| self.cp.external_origin().map(str::to_owned))
                .flatten(),
            worker_config,
            proxy: self.cp.proxy.for_delegated_space(),
            clock: Arc::new(neha_space::clock::SystemClock),
            presence_clock: Box::new(neha_space::presence::SystemClock),
            private_roots: self.stdio_private_roots(),
            delegated: Some(neha_space::server::DelegatedSpaceOptions {
                authority: Arc::clone(self) as Arc<dyn SessionAuthority>,
                directory: self.directory(),
                space_id: Some(space.id.to_string()),
                policy: self.cp.policy.clone(),
                cluster_node,
                database: None,
                space_id_override: None,
                storage: Some(storage),
                shared: Some(Arc::clone(&self.shared_transport)),
                models: delegated_models.clone(),
                hosted_compute,
            }),
        };
        #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
        if let Some((pool, control)) = &self.cluster_test_pool {
            let pools = Arc::new(neha_space::postgres::PgPools {
                business: Arc::new(pool.clone()),
                control: Arc::new(control.clone()),
            });
            let delegated = options
                .delegated
                .as_mut()
                .expect("a delegated open carries its seams");
            delegated.database = Some(neha_space::postgres::Database::Postgres(pools));
            delegated.space_id_override = Some(space.id);
        }
        let opening = neha_space::OpeningSpace::open(options).await?;
        if self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local {
            opening.set_local_host(public_host);
        }
        let bot_url = if self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local {
            let mut url = reqwest::Url::parse(&public_url)
                .map_err(|error| HostingError::Message(format!("the Space origin: {error}")))?;
            url.set_host(Some("127.0.0.1"))
                .map_err(|_| HostingError::Message("the Space origin has no host".to_owned()))?;
            url.origin().ascii_serialization()
        } else {
            public_url.clone()
        };
        opening
            .set_bot_url(bot_url)
            .map_err(|message| HostingError::Message(message.to_owned()))?;
        // A drain or fence that began while the Space was opening must abort
        // before any billing, recovery, or Run work below starts on a runtime
        // the unload would never hand off.
        if let Some(error) = self.stopped_opening() {
            self.abort_stopped_opening(space.id, opening).await;
            return Err(error);
        }
        opening.start_billing_reconciliation(delegated_models);
        let opened = async {
            let server = opening.server();
            let owner = self
                .cp
                .store
                .account(space.owner_account_id)
                .await?
                .ok_or_else(|| HostingError::Message("the Space Owner is gone".to_owned()))?;
            server
                .provision_delegated_owner(
                    &self.cp.subject(space.id, owner.id),
                    &owner.display_name,
                )
                .await?;
            // The Record may be ahead of the host cache after an ownership
            // transfer committed while this Space was closed.
            self.repair_local_identity_roles(server).await?;
            self.sync_directory(space, server).await?;
            if ticket_path.is_some() {
                server
                    .issue_local_ticket(ticket_path.clone(), &public_url)
                    .await?;
            }
            self.refresh_invitations_on_open(space.id, server).await;
            // Take the cursor before recovery: a Run this recovery fails must be
            // seen by the push follower too.
            let cursor = opening.last_seq().await?;
            // Run work starts below. Re-check the drain before recovery,
            // background tasks, or Run pumps start. This deliberately does not
            // take the serving map: an open runs inside its OnceCell, and a
            // caller may already hold the map while waiting for this cell to
            // initialize (a deletion drains the open that way).
            #[cfg(test)]
            pause_before_recovery(space.id).await;
            if let Some(error) = self.stopped_opening() {
                return Err(error);
            }
            #[cfg(test)]
            record_open_step(space.id, "recovery");
            opening.recover_runs().await?;
            // A drain that began during recovery must not let the spawns and
            // pump wake below start work either.
            if let Some(error) = self.stopped_opening() {
                return Err(error);
            }
            // A scan the shutdown catches must not enqueue or wake work on
            // this still-unpublished runtime; the gate reads the live
            // deployment state instead of a value sampled before the awaits,
            // and fails closed if the deployment runtime has already dropped.
            let control = Arc::downgrade(self);
            let halt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
                control
                    .upgrade()
                    .is_none_or(|hosting| hosting.pod_is_draining() || hosting.pod_is_fenced())
            });
            opening
                .start_background_tasks(cursor, halt)
                .await
                .map_err(HostingError::Task)?;
            // Platform startup above awaits. A shutdown or fence that began
            // there must refuse this runtime before the queue wake can start a
            // Run or Model attempt on a Space this Pod is no longer opening.
            #[cfg(test)]
            pause_before_publish(space.id).await;
            if let Some(error) = self.stopped_opening() {
                return Err(error);
            }
            #[cfg(test)]
            record_open_step(space.id, "wake");
            Ok::<(), HostingError>(())
        }
        .await;
        if let Err(error) = opened {
            self.abort_stopped_opening(space.id, opening).await;
            return Err(error);
        }

        Ok(Arc::new(opening.finish()))
    }

    /// Returns the running Space for one address and finishes any Member
    /// cleanup that committed while it was unavailable.
    pub(super) async fn space(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        let runtime = self.open_runtime(address).await?;
        let space = self
            .cp
            .store
            .space_by_address(address)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if let Ok(pending) = self.cp.store.pending_space_member_cleanups(space.id).await
            && !pending.is_empty()
        {
            self.start_pending_member_cleanup(space.id, Arc::clone(&runtime))
                .await;
        }
        Ok(runtime)
    }

    /// Returns whether this Pod has self-fenced after missed heartbeats.
    fn pod_is_fenced(&self) -> bool {
        #[cfg(feature = "postgres")]
        {
            self.cluster_node
                .as_ref()
                .is_some_and(|node| node.is_fenced())
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    /// Returns whether this Pod stopped opening Spaces for the drain.
    ///
    /// A Cluster Pod persists the marker in `cluster_nodes`; every deployment
    /// also marks the in-process stop before it releases its first Space.
    fn pod_is_draining(&self) -> bool {
        #[cfg(feature = "postgres")]
        let node = self
            .cluster_node
            .as_ref()
            .is_some_and(|node| node.is_draining());
        #[cfg(not(feature = "postgres"))]
        let node = false;
        node || self.cp.is_shutting_down()
    }

    /// Returns why this Pod must not finish opening a Space, when it must not.
    ///
    /// The open path re-checks this after the lease is acquired and before
    /// recovery, background tasks, or Run pumps start: a drain or fence that
    /// began while the Space was opening must not do work the unload would
    /// abort without a handoff checkpoint.
    fn stopped_opening(&self) -> Option<HostingError> {
        // Fencing outranks a drain: a fenced Pod answers 503, never 421, even
        // when both began together.
        if self.pod_is_fenced() {
            return Some(HostingError::Unavailable("the Pod is fenced".to_owned()));
        }
        if self.pod_is_draining() {
            return Some(HostingError::OwnerMoved);
        }
        None
    }

    /// Aborts a live runtime that was refused before publication because the
    /// Pod began draining or fenced.
    async fn abort_stopped_hosted(self: &Arc<Self>, id: Id, runtime: &SpaceRuntime) {
        if !self.pod_is_fenced() && self.pod_is_draining() {
            if runtime
                .abort_for_drain_with_fence(|| self.pod_is_fenced())
                .await
                && self.cp.proxy.deployment().is_cluster()
                && !self.pod_is_fenced()
                && let Some(wake) = self.fire_handoff_wake(id)
            {
                let _ = wake.await;
            }
        } else {
            runtime.abort().await;
        }
    }

    /// Aborts an incomplete activation refused because the Pod began draining
    /// or fenced.
    async fn abort_stopped_opening(self: &Arc<Self>, id: Id, opening: neha_space::OpeningSpace) {
        if !self.pod_is_fenced() && self.pod_is_draining() {
            if opening
                .abort_for_drain_with_fence(|| self.pod_is_fenced())
                .await
                && self.cp.proxy.deployment().is_cluster()
                && !self.pod_is_fenced()
                && let Some(wake) = self.fire_handoff_wake(id)
            {
                let _ = wake.await;
            }
        } else {
            opening.abort().await;
        }
    }

    /// Tears down a runtime built by `open_runtime` that cannot be published,
    /// serialized with `unload_runtime` and `stop_space_runtime` on
    /// `shutdowns[id]`.
    ///
    /// Keeps `id` registered in `self.opening` until teardown finishes (when
    /// this caller still owns `cell`) so `RunningHosting::shutdown()` cannot
    /// observe both `spaces` and `opening` empty and exit while a drain
    /// checkpoint is still running. If `unload_runtime` or `stop_space_runtime`
    /// already claimed and removed `cell` from `self.opening`, that caller
    /// already tore down `runtime` under `shutdowns[id]`, so this is a no-op.
    async fn abort_unpublished_open(
        self: &Arc<Self>,
        id: Id,
        cell: &OpeningCell,
        runtime: &Arc<SpaceRuntime>,
        drain_handoff: bool,
    ) {
        let shutdown = self.shutdown_lock(id).await;
        let _shutdown = shutdown.lock().await;
        let still_owns_cell = {
            let opening = self.opening.lock().await;
            opening
                .get(&id)
                .is_some_and(|current| Arc::ptr_eq(current, cell))
        };
        if !still_owns_cell {
            // `cluster_round` clears `self.opening` on a fence without awaiting
            // in-flight `OnceCell`s so a wedged open cannot block fencing. If
            // nobody else tore this runtime down, close and abort it here so
            // background tasks and Run pumps never leak alive on a fenced Pod.
            if !runtime.is_closed() {
                runtime.abort().await;
            }
            return;
        }
        if drain_handoff && !self.pod_is_fenced() {
            if runtime
                .abort_for_drain_with_fence(|| self.pod_is_fenced())
                .await
                && self.cp.proxy.deployment().is_cluster()
                && !self.pod_is_fenced()
                && let Some(wake) = self.fire_handoff_wake(id)
            {
                let _ = wake.await;
            }
        } else {
            runtime.abort().await;
        }
        let mut opening = self.opening.lock().await;
        if opening
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, cell))
        {
            opening.remove(&id);
        }
    }

    /// Waits for a Space that already entered its post-`store.drain()`
    /// checkpoint window to close, so callers receive `421` (or `503` if
    /// fenced) only after the lease is released rather than a transient `503`.
    async fn wait_for_draining_close(&self, runtime: &SpaceRuntime) -> StatusCode {
        runtime.wait_for_close(SOCKET_CLOSE_GRACE).await;
        if self.pod_is_fenced() {
            StatusCode::SERVICE_UNAVAILABLE
        } else {
            StatusCode::MISDIRECTED_REQUEST
        }
    }

    /// Opens or returns a Space runtime without running pending Member cleanup.
    pub(super) async fn open_runtime(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        if self.role == Role::Host {
            return Err(StatusCode::MISDIRECTED_REQUEST);
        }
        if self.pod_is_fenced() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let space = self
            .cp
            .store
            .space_by_address(address)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if space.deleted_at.is_some() || space.status != "active" {
            return Err(StatusCode::NOT_FOUND);
        }
        // A Space this Pod already serves keeps serving while the Pod drains:
        // in-flight Bot CLI callbacks, client commands, and file reads must not
        // fail merely because no new Space is opened here. Once its store has
        // drained for the final checkpoint, wait for the close so the caller
        // gets `421` after the lease releases instead of a `503` from a closed
        // store.
        if let Some(runtime) = self.spaces.lock().await.get(&space.id).cloned() {
            if runtime.is_draining_store_closed() {
                return Err(self.wait_for_draining_close(&runtime).await);
            }
            return Ok(runtime);
        }
        // Fencing outranks draining; check both before any Cluster owner lookup
        // so a draining Pod avoids a redundant database roundtrip.
        if self.pod_is_fenced() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        // This Pod no longer holds the Space and is stopping: do not take the
        // lease back. Answer 421 so the client reaches the new Owner.
        if self.pod_is_draining() {
            return Err(StatusCode::MISDIRECTED_REQUEST);
        }
        #[cfg(feature = "postgres")]
        if self.cp.proxy.deployment().is_cluster() {
            match self.owner(space.id).await {
                Ok(control::Owner::Remote { .. }) => return Err(StatusCode::MISDIRECTED_REQUEST),
                // An expired or missing Owner is claimable. The atomic lease
                // acquire below remains authoritative: draining only keeps
                // the Gateway from assigning new cold Spaces; liveness is
                // decided solely by the 15-second Pod heartbeat.
                Ok(control::Owner::Unavailable) => {}
                _ => {}
            }
        }
        #[cfg(test)]
        pause_opening_admission(space.id).await;
        // The check and the insertion share the opening lock, so a shutdown
        // that observed both maps empty cannot be broken by an open that was
        // descheduled between its check and this insertion.
        let cell = {
            let mut opening = self.opening.lock().await;
            if self.pod_is_fenced() {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            if self.pod_is_draining() {
                return Err(StatusCode::MISDIRECTED_REQUEST);
            }
            opening
                .entry(space.id)
                .or_insert_with(|| Arc::new(tokio::sync::OnceCell::new()))
                .clone()
        };
        let result = cell
            .get_or_init(|| async {
                #[cfg(any(test, feature = "test-support"))]
                pause_open(space.id).await;
                let current = self.cp.store.space(space.id).await.ok().flatten();
                if current.is_none_or(|current| {
                    current.deleted_at.is_some() || current.status != "active"
                }) {
                    return Err("the Space was deleted".to_owned());
                }
                self.open_space(&space)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await;
        match result {
            Ok(runtime) => {
                let mut spaces = self.spaces.lock().await;
                // Another request may have won the insertion while this one
                // waited for the shared open: it is the serving runtime.
                if let Some(existing) = spaces.get(&space.id).cloned() {
                    drop(spaces);
                    if existing.is_draining_store_closed() {
                        return Err(self.wait_for_draining_close(&existing).await);
                    }
                    return Ok(existing);
                }
                // A fence or a drain that began during the open must abort the
                // runtime this request just built, before it can serve a
                // single request or keep a lease this Pod may no longer hold.
                if self.pod_is_fenced() {
                    drop(spaces);
                    self.abort_unpublished_open(space.id, &cell, runtime, false)
                        .await;
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                if self.pod_is_draining() {
                    drop(spaces);
                    self.abort_unpublished_open(space.id, &cell, runtime, true)
                        .await;
                    return Err(StatusCode::MISDIRECTED_REQUEST);
                }
                let current = match self.cp.store.space(space.id).await {
                    Ok(current) => current,
                    Err(_) => {
                        drop(spaces);
                        self.abort_unpublished_open(space.id, &cell, runtime, false)
                            .await;
                        return Err(StatusCode::INTERNAL_SERVER_ERROR);
                    }
                };
                // The host-row read above awaits under the lock, so a fence or
                // shutdown may have begun after the pre-read check. Fencing
                // always outranks draining.
                if self.pod_is_fenced() {
                    drop(spaces);
                    self.abort_unpublished_open(space.id, &cell, runtime, false)
                        .await;
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                if self.pod_is_draining() {
                    drop(spaces);
                    self.abort_unpublished_open(space.id, &cell, runtime, true)
                        .await;
                    return Err(StatusCode::MISDIRECTED_REQUEST);
                }
                if current.is_none_or(|current| {
                    current.deleted_at.is_some() || current.status != "active"
                }) {
                    drop(spaces);
                    self.abort_unpublished_open(space.id, &cell, runtime, false)
                        .await;
                    return Err(StatusCode::NOT_FOUND);
                }
                if runtime.is_closed() {
                    drop(spaces);
                    self.abort_unpublished_open(space.id, &cell, runtime, false)
                        .await;
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                spaces.insert(space.id, Arc::clone(runtime));
                Ok(Arc::clone(runtime))
            }
            Err(error) => {
                // A failed open leaves no cached failure: the next request
                // tries again after a transient disk or lock problem.
                {
                    let mut opening = self.opening.lock().await;
                    if opening
                        .get(&space.id)
                        .is_some_and(|current| Arc::ptr_eq(current, &cell))
                    {
                        opening.remove(&space.id);
                    }
                }
                // Fencing outranks a drain: a fenced Pod must answer 503 even
                // when a stop began during the same open.
                if self.pod_is_fenced() {
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                // A stop that began during the open makes another Pod the
                // right destination, whatever the local failure was.
                if self.pod_is_draining() {
                    return Err(StatusCode::MISDIRECTED_REQUEST);
                }
                tracing::warn!(
                    target: "neha::hosting",
                    space = %space.id,
                    error = %error,
                    "a Space could not be opened"
                );
                #[cfg(feature = "postgres")]
                let status = if self.cp.proxy.deployment().is_cluster() {
                    if matches!(
                        self.owner(space.id).await,
                        Ok(control::Owner::Remote { .. })
                    ) {
                        Err(StatusCode::MISDIRECTED_REQUEST)
                    } else {
                        Err(StatusCode::SERVICE_UNAVAILABLE)
                    }
                } else {
                    Err(StatusCode::INTERNAL_SERVER_ERROR)
                };
                #[cfg(feature = "postgres")]
                return status;
                #[cfg(not(feature = "postgres"))]
                {
                    let _ = space;
                    Err(StatusCode::INTERNAL_SERVER_ERROR)
                }
            }
        }
    }

    /// Releases one Space during a bounded Pod drain and returns any spawned
    /// handoff wake task so shutdown can await it before exiting.
    pub(super) async fn drain_space(
        self: &Arc<Self>,
        id: Id,
        drain: Option<SpaceDrain>,
    ) -> Option<JoinHandle<()>> {
        let (result, wake) = self.unload_runtime_with_wake(id, true, false, drain).await;
        if let Err(error) = result {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_space_failed",
                space = %id,
                error = %error,
                "the Space could not finish its drain checkpoint"
            );
        }
        wake
    }

    /// Runs fencing, idle passivation, and the elected wakeup scan.
    #[cfg(feature = "postgres")]
    pub(super) async fn cluster_round(
        self: &Arc<Self>,
        scan_wakeups: bool,
    ) -> Result<(), HostingError> {
        let Some(node) = &self.cluster_node else {
            if self.cp.proxy.deployment().is_cluster() {
                self.retry_control_round().await?;
            }
            if scan_wakeups {
                self.cp
                    .auth_state
                    .sweep()
                    .await
                    .map_err(|error| HostingError::Message(error.to_string()))?;
            }
            return Ok(());
        };
        if node.is_fenced() {
            self.opening.lock().await.clear();
            let spaces = self.spaces.lock().await.keys().copied().collect::<Vec<_>>();
            for id in &spaces {
                if let Some(runtime) = self.spaces.lock().await.get(id) {
                    runtime.close();
                }
            }
            for id in spaces {
                let _ = self.unload_runtime(id, false, false, None).await;
            }
            return Ok(());
        }
        self.retry_control_round().await?;
        if scan_wakeups {
            self.retry_pending_directory_syncs().await;
            self.cp
                .auth_state
                .sweep()
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
        }
        let closed = self
            .spaces
            .lock()
            .await
            .iter()
            .filter(|(_, runtime)| runtime.is_closed_or_lost_ownership())
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in closed {
            if let Err(error) = self.unload_runtime(id, true, false, None).await {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.unload_space_failed",
                    space = %id,
                    error = %error,
                    "a closed Space could not finish its unload checkpoint"
                );
            }
        }
        if self.cp.proxy.deployment().is_cluster()
            && !node.is_draining()
            && !self.cp.is_shutting_down()
        {
            let idle_window = std::env::var("NEHA_PASSIVATION_IDLE_SECONDS")
                .ok()
                .and_then(|value| value.trim().parse::<u64>().ok())
                .filter(|seconds| *seconds > 0)
                .map(Duration::from_secs)
                .unwrap_or(Duration::from_secs(300));
            let idle = self
                .spaces
                .lock()
                .await
                .iter()
                .filter(|(_, runtime)| runtime.passivation_due(idle_window))
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for id in idle {
                if let Err(error) = self.unload_runtime(id, true, true, None).await {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.passivate_space_failed",
                        space = %id,
                        error = %error,
                        "an idle Space could not finish its passivation checkpoint"
                    );
                }
            }
        }
        if scan_wakeups {
            self.wake_round().await?;
        }
        Ok(())
    }

    /// Closes and removes one runtime, optionally persisting passivation state.
    ///
    /// `drain` is `Some(request)` when a stopping Pod unloads the Space: it
    /// reaches a safe point for its active Runs (at most `request.budget`),
    /// its commands settle, its checkpoint releases the lease, and only then
    /// does it stop serving and answer `1012`. A Cluster handoff has a
    /// successor Owner and skips worker parking; a Standalone stop has none
    /// and stops its Hosted Workers before the final flush.
    #[cfg(any(test, feature = "postgres"))]
    async fn unload_runtime(
        self: &Arc<Self>,
        id: Id,
        release: bool,
        prepare_passivation: bool,
        drain: Option<SpaceDrain>,
    ) -> Result<(), HostingError> {
        self.unload_runtime_with_wake(id, release, prepare_passivation, drain)
            .await
            .0
    }

    async fn unload_runtime_with_wake(
        self: &Arc<Self>,
        id: Id,
        release: bool,
        prepare_passivation: bool,
        drain: Option<SpaceDrain>,
    ) -> (Result<(), HostingError>, Option<JoinHandle<()>>) {
        let shutdown = self.shutdown_lock(id).await;
        let _shutdown = shutdown.lock().await;
        let opening = self.opening.lock().await.remove(&id);
        let runtime = self.spaces.lock().await.get(&id).cloned();
        let runtime = match (runtime, opening) {
            (Some(runtime), _) => Some(runtime),
            (None, Some(cell)) => cell
                .get_or_init(|| async {
                    Err::<Arc<SpaceRuntime>, String>("the Space is draining".to_owned())
                })
                .await
                .as_ref()
                .ok()
                .cloned(),
            (None, None) => None,
        };
        let Some(runtime) = runtime else {
            return (Ok(()), None);
        };
        let fenced = self.pod_is_fenced();
        let drain = drain.filter(|_| release && !fenced);
        let mode = match (release && !fenced, drain) {
            (false, _) => neha_space::UnloadMode::Fenced,
            (true, Some(request)) => neha_space::UnloadMode::Drain {
                budget: request.budget,
                handoff: request.handoff,
            },
            (true, None) => neha_space::UnloadMode::Stop {
                passivate: prepare_passivation,
            },
        };
        let outcome = runtime
            .unload_with_fence(mode, || self.pod_is_fenced())
            .await;
        let drained = drain.is_some() && !outcome.fenced;
        #[cfg(test)]
        if drained {
            if outcome.parked_workers {
                record_drain_step(id, "manager_stopped");
                record_drain_step(id, "parked_workers");
            }
            record_drain_step(id, "checkpoint");
        }
        self.spaces.lock().await.remove(&id);
        #[cfg(test)]
        if drained {
            record_drain_step(id, "removed");
        }
        if drained {
            // The last thing a drain does to its clients: `pod_draining()` is
            // still true, so every socket handler answers a standard 1012 and
            // the client reconnects silently to the new or restarted Space.
            runtime.close();
            #[cfg(test)]
            record_drain_step(id, "closed");
        }
        let wake = if outcome.wake_after_handoff
            && !outcome.fenced
            && !self.pod_is_fenced()
            && drain.is_some_and(|request| request.handoff)
        {
            self.fire_handoff_wake(id)
        } else {
            None
        };
        // Wait for accepted WebSocket handlers (clients, Computers, and
        // Viewers) to finish flushing their `1012` close frame before the
        // process can exit, bounded so a wedged peer cannot stall shutdown.
        if drained
            && !runtime
                .wait_for_accepted_sockets_bounded(SOCKET_CLOSE_GRACE)
                .await
        {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_socket_close_timeout",
                space = %id,
                "accepted WebSocket handlers did not finish flushing 1012 within the grace"
            );
        }
        drop(runtime);
        (outcome.checkpoint_result.map_err(Into::into), wake)
    }

    /// Asks the Gateway to wake this Space's new Owner and returns the spawned
    /// handle so shutdown can await it before exiting.
    ///
    /// The due-now wakeup the drain checkpoint wrote keeps the work from
    /// stalling even when this request fails; firing it here cuts the
    /// Unattended Run handoff to about one request.
    fn fire_handoff_wake(self: &Arc<Self>, id: Id) -> Option<JoinHandle<()>> {
        #[cfg(test)]
        record_drain_step(id, "wake");
        #[cfg(feature = "postgres")]
        {
            let gateway = self.gateway_url()?;
            let hosting = Arc::clone(self);
            Some(tokio::spawn(async move {
                if let Err(error) = hosting.wake_space_through_gateway(id, &gateway).await {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.handoff_wake_failed",
                        space = %id,
                        error = %error,
                        "the handoff wake failed; the due-now wakeup remains for the scanner"
                    );
                }
            }))
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = id;
            None
        }
    }

    /// Scans due wakeups once and activates cold Spaces without a Gateway.
    #[cfg(feature = "postgres")]
    async fn wake_round(self: &Arc<Self>) -> Result<(), HostingError> {
        if !self.cp.proxy.deployment().is_cluster()
            || self.cp.is_shutting_down()
            || self
                .cluster_node
                .as_ref()
                .is_some_and(|node| node.is_draining())
        {
            return Ok(());
        }
        let Some(pool) = &self.cp.cluster_pool else {
            return Ok(());
        };
        let candidates = self
            .cp
            .store
            .all_spaces()
            .await?
            .into_iter()
            .filter(|space| space.deleted_at.is_none() && space.status == "active")
            .map(|space| space.id)
            .collect::<Vec<_>>();
        let Some(mut scanner) = neha_space::postgres::cluster::try_wake_scanner_lock(pool)
            .await
            .map_err(|error| {
                HostingError::Message(format!("the wakeup scanner lock failed: {error}"))
            })?
        else {
            return Ok(());
        };
        let due = neha_space::postgres::cluster::due_wakeups_in(&mut scanner, &candidates)
            .await
            .map_err(|error| HostingError::Message(error.to_string()))?;
        scanner
            .commit()
            .await
            .map_err(|error| HostingError::Message(format!("the wakeup scan failed: {error}")))?;
        for id in due {
            if let Err(error) = self.wake_space(id).await {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.wake_failed",
                    space = %id,
                    error = %error,
                    "the due Space could not be woken; its deadline remains pending"
                );
            }
        }
        if !self.cluster_fenced_or_draining() && self.cluster_drift_reconcile_due() {
            match self.cp.store.try_maintenance_lock().await {
                Ok(Some(_lease)) => {
                    self.mark_cluster_drift_reconcile_ran();
                    self.reconcile_drifted_space_directories().await;
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(
                        target: "neha::cluster",
                        event = "cluster.directory_drift_lock_failed",
                        error = %error,
                        "could not acquire maintenance lock for directory drift recovery"
                    );
                }
            }
        }
        Ok(())
    }

    /// Wakes one active Space through the Gateway, or locally when none exists.
    #[cfg(feature = "postgres")]
    pub(super) async fn wake_space(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        if let Some(gateway) = self.gateway_url() {
            return self.wake_space_through_gateway(id, &gateway).await;
        }
        self.wake_space_local(id).await
    }

    fn gateway_url(&self) -> Option<String> {
        self.gateway_url.get().cloned().or_else(|| {
            std::env::var("NEHA_GATEWAY_URL")
                .ok()
                .map(|value| value.trim().trim_end_matches('/').to_owned())
                .filter(|value| !value.is_empty())
        })
    }

    /// Opens one active Space in this process without routing through the Gateway.
    pub(super) async fn wake_space_local(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        let Some(space) = self.cp.store.space(id).await? else {
            return Ok(());
        };
        if space.deleted_at.is_some() || space.status != "active" {
            return Ok(());
        }
        let runtime = self.open_runtime(&space.address).await.map_err(|status| {
            if status == StatusCode::MISDIRECTED_REQUEST {
                HostingError::OwnerMoved
            } else {
                HostingError::Unavailable(format!(
                    "the Space could not be woken locally ({status})"
                ))
            }
        })?;
        runtime.wake();
        Ok(())
    }

    /// Activates one restored Space and synchronously finishes Member cleanup.
    pub(super) async fn unfreeze_space_local(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        if self.role == Role::Host {
            return Err(HostingError::OwnerMoved);
        }
        let space = self
            .cp
            .store
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status == "active")
            .ok_or(HostingError::NotFound("no such Space"))?;
        #[cfg(any(test, feature = "test-support"))]
        let _done = UnfreezeDoneGuard(take_unfreeze_done(id));
        let runtime = self.open_runtime(&space.address).await.map_err(|status| {
            if status == StatusCode::MISDIRECTED_REQUEST {
                HostingError::OwnerMoved
            } else {
                HostingError::Unavailable(format!("the Space could not be opened ({status})"))
            }
        })?;
        runtime.wake();
        #[cfg(any(test, feature = "test-support"))]
        pause_unfreeze_cleanup(id).await;
        if let Err(error) = self.cleanup_pending_members(id, &runtime).await {
            self.stop_space_runtime(id).await;
            if let Some(current) = self.cp.store.space(id).await?
                && (current.status != "active" || current.deleted_at.is_some())
            {
                return Err(HostingError::Unavailable(
                    "the Space was disabled while unfreezing".to_owned(),
                ));
            }
            return Err(error);
        }
        if let Some(current) = self.cp.store.space(id).await?
            && (current.status != "active" || current.deleted_at.is_some())
        {
            self.stop_space_runtime(id).await;
            return Err(HostingError::Unavailable(
                "the Space was disabled while unfreezing".to_owned(),
            ));
        }
        Ok(())
    }

    #[cfg(feature = "postgres")]
    async fn wake_space_through_gateway(
        self: &Arc<Self>,
        id: Id,
        gateway: &str,
    ) -> Result<(), HostingError> {
        let url = reqwest::Url::parse(&format!("{gateway}/internal/spaces/{id}/wake"))
            .map_err(|error| HostingError::Message(format!("the Gateway URL: {error}")))?;
        let host = match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => {
                return Err(HostingError::Message(
                    "the Gateway URL has no host".to_owned(),
                ));
            }
        };
        let path = url.path().to_owned();
        let method = axum::http::Method::POST;
        let uri = path
            .parse::<axum::http::Uri>()
            .map_err(|_| HostingError::Message("the Gateway wake path is invalid".to_owned()))?;
        let signature = self
            .cp
            .proxy
            .sign_internal(&method, &uri, &host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        let response = self
            .cp
            .mail_http
            .post(url)
            .header("host", host)
            .header(GATEWAY_SIGNATURE_HEADER, signature)
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map_err(|error| HostingError::Message(format!("the Gateway wake failed: {error}")))?;
        if !response.status().is_success() {
            return Err(HostingError::Message(format!(
                "the Gateway wake returned {}",
                response.status()
            )));
        }
        Ok(())
    }

    /// Activates a restored Space through the Gateway or a healthy Space Pod.
    async fn unfreeze_space_through_gateway(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        let path = format!("/internal/spaces/{id}/unfreeze");
        if let Some(gateway) = self.gateway_url() {
            let url = reqwest::Url::parse(&format!("{gateway}{path}"))
                .map_err(|error| HostingError::Message(format!("the Gateway URL: {error}")))?;
            return self.post_unfreeze(url, &path).await;
        }
        let address = self.healthy_space_node().await?;
        let url = reqwest::Url::parse(&format!("http://{address}{path}"))
            .map_err(|error| HostingError::Message(format!("the Space Pod address: {error}")))?;
        self.post_unfreeze(url, &path).await
    }

    async fn post_unfreeze(&self, url: reqwest::Url, path: &str) -> Result<(), HostingError> {
        let host = match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => {
                return Err(HostingError::Message(
                    "the unfreeze URL has no host".to_owned(),
                ));
            }
        };
        let uri = path
            .parse::<axum::http::Uri>()
            .map_err(|_| HostingError::Message("the unfreeze path is invalid".to_owned()))?;
        let signature = self
            .cp
            .proxy
            .sign_internal(&axum::http::Method::POST, &uri, &host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        let response = self
            .cp
            .mail_http
            .post(url)
            .header("host", host)
            .header(GATEWAY_SIGNATURE_HEADER, signature)
            .timeout(self.unfreeze_timeout)
            .send()
            .await
            .map_err(|error| {
                HostingError::Message(format!("the Space unfreeze failed: {error}"))
            })?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(HostingError::Unavailable(format!(
                "the Space unfreeze returned {}",
                response.status()
            )))
        }
    }

    /// Disables or restores one Space for an Operator.
    pub async fn set_space_disabled(
        self: &Arc<Self>,
        operator: &HostAccount,
        id: Id,
        disabled: bool,
    ) -> Result<HostSpace, HostingError> {
        self.cp
            .require_fresh_operator(operator, "only an Operator can administer Spaces")
            .await?;
        let lifecycle = self.restore_lifecycle_lock(id).await;
        let _lifecycle = lifecycle.lock().await;
        let _space = self.cp.space_change_lock(id).await?;
        let mut space = self
            .cp
            .store
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status != "deleted")
            .ok_or(HostingError::NotFound("no such Space"))?;
        if !matches!(space.status.as_str(), "active" | "disabled") {
            return Err(HostingError::Message(
                "only an active or disabled Space can change status".to_owned(),
            ));
        }
        if disabled {
            #[cfg(not(feature = "postgres"))]
            let target = control::Owner::Local { epoch: 0 };
            #[cfg(feature = "postgres")]
            let target = if self.cp.proxy.deployment().is_cluster() {
                self.owner(id).await?
            } else {
                control::Owner::Local { epoch: 0 }
            };
            let epoch = self.fence_space_with_worker_cleanup(id, true).await?;
            let was_active = space.status == "active";
            if was_active {
                {
                    let _spaces = self.spaces.lock().await;
                    if !self.cp.store.set_space_status(id, "disabled").await? {
                        return Err(HostingError::NotFound("no such Space"));
                    }
                }
            }
            space.status = "disabled".to_owned();
            if self.cp.proxy.deployment().is_cluster() {
                if let Err(error) = self
                    .deliver_control_to(
                        control::ControlRequest::Freeze {
                            space_id: id,
                            epoch,
                        },
                        match target {
                            control::Owner::Local { .. } => control::Owner::Local { epoch },
                            target => target,
                        },
                        true,
                    )
                    .await
                {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.freeze_control_failed",
                        space = %id,
                        error = %error,
                        "a frozen Space's Owner notification will be retried"
                    );
                    return Err(HostingError::Unavailable(
                        "the Space is disabled, but Owner cleanup is incomplete; retry the freeze"
                            .to_owned(),
                    ));
                }
            } else {
                if was_active {
                    self.stop_space_runtime(id).await;
                }
                if let Err(error) = self.stop_space_workers_at(id, true, epoch).await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.freeze_workers_failed",
                        space = %id,
                        error = %error,
                        "a frozen Space could not remove every worker; their cleanup will be retried"
                    );
                    return Err(HostingError::Unavailable(
                        "the Space is disabled, but Worker cleanup is incomplete; retry the freeze"
                            .to_owned(),
                    ));
                }
            }
        } else {
            if space.status == "disabled" {
                if !self.cp.store.set_space_status(id, "active").await? {
                    return Err(HostingError::NotFound("no such Space"));
                }
                if self.role == Role::Host {
                    if let Err(error) = self.unfreeze_space_through_gateway(id).await {
                        self.compensate_failed_unfreeze(id).await;
                        return Err(HostingError::UnfreezeIncomplete(format!(
                            "the Space could not be unfrozen: {error}"
                        )));
                    }
                    space.status = "active".to_owned();
                    return Ok(space);
                }
                let runtime = match self.open_runtime(&space.address).await {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        if error == StatusCode::NOT_FOUND {
                            return Err(HostingError::NotFound("no such Space"));
                        }
                        self.compensate_failed_unfreeze(id).await;
                        return Err(HostingError::Unavailable(
                            "the Space could not be opened".to_owned(),
                        ));
                    }
                };
                if let Err(error) = self.cleanup_pending_members(id, &runtime).await {
                    self.compensate_failed_unfreeze(id).await;
                    return Err(HostingError::Unavailable(format!(
                        "the Space's pending Member cleanup could not finish: {error}"
                    )));
                }
                space.status = "active".to_owned();
            }
        }
        Ok(space)
    }

    /// Completes a failed unfreeze as a durable, retryable Freeze.
    async fn compensate_failed_unfreeze(&self, id: Id) {
        if let Err(error) = self.cp.store.set_space_status(id, "disabled").await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.unfreeze_rollback_failed",
                space = %id,
                error = %error,
                "the Space could not be marked disabled after a failed unfreeze"
            );
        }
        #[cfg(not(feature = "postgres"))]
        let target = control::Owner::Local { epoch: 0 };
        #[cfg(feature = "postgres")]
        let target = if self.cp.proxy.deployment().is_cluster() {
            self.owner(id).await.unwrap_or(control::Owner::Unavailable)
        } else {
            control::Owner::Local { epoch: 0 }
        };
        let epoch = match self.fence_space_with_worker_cleanup(id, true).await {
            Ok(epoch) => epoch,
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.unfreeze_compensation_failed",
                    space = %id,
                    error = %error,
                    "the failed unfreeze could not persist its compensating Freeze"
                );
                return;
            }
        };
        if self.cp.proxy.deployment().is_cluster() {
            let target = match target {
                control::Owner::Local { .. } => control::Owner::Local { epoch },
                target => target,
            };
            if let Err(error) = self
                .deliver_control_to(
                    control::ControlRequest::Freeze {
                        space_id: id,
                        epoch,
                    },
                    target,
                    true,
                )
                .await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.unfreeze_compensation_failed",
                    space = %id,
                    error = %error,
                    "the compensating Freeze remains pending"
                );
            }
        } else {
            self.stop_space_runtime(id).await;
            if let Err(error) = self.stop_space_workers_at(id, true, epoch).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.unfreeze_compensation_failed",
                    space = %id,
                    error = %error,
                    "the compensating Worker cleanup remains pending"
                );
            }
        }
    }

    /// Retries a Space a previous start reserved but never opened.
    pub(super) async fn reconcile_spaces(self: &Arc<Self>) -> Result<(), HostingError> {
        let creating = self.cp.store.spaces_by_status("creating").await?;
        for space in creating {
            match self.open_space(&space).await {
                Ok(runtime) => {
                    if let Err(error) = self.cp.store.activate_space(space.id).await {
                        runtime.abort().await;
                        return Err(error.into());
                    }
                    self.spaces.lock().await.insert(space.id, runtime);
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.reconcile_failed",
                        space = %space.id,
                        error = %error,
                        "a reserved Space could not be opened"
                    );
                }
            }
        }
        Ok(())
    }
}

/// Returns the `host[:port]` authority of one public origin.
fn public_authority(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Returns the stable loopback hostname a Local deployment derives from its
/// canonical home path.
#[must_use]
pub fn local_domain(root: &Path) -> String {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    neha_space::server::local_browser_host(&root)
}

/// Validates the external HTTPS origin a Local Space additionally serves.
///
/// Only a Local deployment may have one, it must be a canonical HTTPS origin
/// with no path, query, fragment, or credentials, and it must name a public
/// host rather than a loopback or unspecified address.
fn normalize_external_origin(
    external: Option<String>,
    deployment: neha_space::config::DeploymentMode,
    multi_space: bool,
    local_origin: &str,
) -> Result<Option<String>, HostingError> {
    let Some(value) = external else {
        return Ok(None);
    };
    if deployment != neha_space::config::DeploymentMode::Local || multi_space {
        return Err(HostingError::Message(
            "an external origin is available only to a Local single-Space deployment".to_owned(),
        ));
    }
    let origin = neha_space::server::normalize_public_url(Some(value))
        .map_err(|error| HostingError::Message(error.to_string()))?
        .expect("a supplied external origin normalizes to one origin");
    // A Local Space's loopback listener is plain HTTP, so an external HTTPS
    // origin can never literally equal it. What must be refused is a public
    // URL that names the same machine anyway: a proxy pointing at
    // `localhost`/`*.localhost`/a loopback or unspecified address would make
    // the deployment treat its own plaintext loopback traffic as the TLS
    // origin, pin HSTS there, and cut off the local computer ticket.
    let parsed = reqwest::Url::parse(&origin)
        .map_err(|error| HostingError::Message(format!("the external origin: {error}")))?;
    let host = parsed.host_str().unwrap_or_default();
    let local_host = reqwest::Url::parse(local_origin)
        .ok()
        .and_then(|local| local.host_str().map(str::to_owned));
    let same_local_host = local_host
        .as_deref()
        .is_some_and(|local| bare_host(host).eq_ignore_ascii_case(bare_host(local)));
    if local_http_host(host) || unspecified_host(host) || same_local_host {
        return Err(HostingError::Message(
            "the external origin must name a public host, not a loopback or unspecified address \
             or the Local origin's host"
                .to_owned(),
        ));
    }
    Ok(Some(origin))
}

/// Returns a host with its optional trailing DNS dot and IPv6 brackets removed.
fn bare_host(host: &str) -> &str {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

/// Returns whether an HTTP origin names this loopback listener safely.
fn local_http_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let host = bare_host(&host);
    host == "localhost"
        || host
            .strip_suffix(".localhost")
            .is_some_and(|name| !name.is_empty())
        || host.parse::<std::net::IpAddr>().is_ok_and(loopback_address)
}

/// Returns whether one host names an unspecified address such as `0.0.0.0`.
fn unspecified_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    bare_host(&host)
        .parse::<std::net::IpAddr>()
        .is_ok_and(unspecified_address)
}

/// Returns whether one address is loopback, including an IPv4-mapped IPv6
/// address such as `::ffff:127.0.0.1` that reaches the same interface.
fn loopback_address(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(address) => address.is_loopback(),
        std::net::IpAddr::V6(address) => {
            address.is_loopback()
                || address
                    .to_ipv4_mapped()
                    .is_some_and(|address| address.is_loopback())
        }
    }
}

/// Returns whether one address is unspecified, IPv4-mapped forms included.
fn unspecified_address(address: std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(address) => address.is_unspecified(),
        std::net::IpAddr::V6(address) => {
            address.is_unspecified()
                || address
                    .to_ipv4_mapped()
                    .is_some_and(|address| address.is_unspecified())
        }
    }
}

/// Returns whether a Host authority names the SingleOrigin listener's origin.
fn single_origin_host(host: &str, origin: &reqwest::Url) -> bool {
    let Some((scheme, _)) = origin.as_str().split_once("://") else {
        return false;
    };
    let Some(origin_host) = origin.host_str() else {
        return false;
    };
    let authority = match origin.port() {
        Some(port) => format!("{origin_host}:{port}"),
        None => origin_host.to_owned(),
    };
    neha_space::server::canonical_authority(&authority, scheme)
        .zip(neha_space::server::canonical_authority(host, scheme))
        .is_some_and(|(expected, actual)| expected == actual)
}

/// Refuses the Local-only origin shapes from a Cluster SingleOrigin listener.
fn validate_cluster_single_origin_origin(
    deployment: neha_space::config::DeploymentMode,
    multi_space: bool,
    origin: &reqwest::Url,
) -> Result<(), HostingError> {
    if !deployment.is_cluster() || multi_space {
        return Ok(());
    }
    let host = origin.host_str().unwrap_or_default();
    let local = host.eq_ignore_ascii_case("localhost")
        || host.to_ascii_lowercase().ends_with(".localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if origin.scheme() != "https" || host.is_empty() || local {
        return Err(HostingError::Message(
            "a Cluster SingleOrigin deployment needs a public domain and HTTPS, not a Local origin"
                .to_owned(),
        ));
    }
    Ok(())
}

pub(crate) type SpaceRuntime = neha_space::HostedSpace;

impl RunningHosting {
    /// Returns the one-time setup URL for an uninitialized SingleOrigin deployment.
    #[must_use]
    pub fn setup_url(&self) -> Option<&str> {
        self.setup_url.as_deref()
    }

    /// Returns the File store configuration shared by this deployment's Spaces.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.hosting.cp.storage
    }

    /// Returns the base domain the deployment serves.
    #[must_use]
    pub fn domain(&self) -> &str {
        self.hosting.cp.domain()
    }

    /// Returns the external HTTPS origin this deployment also serves.
    #[must_use]
    pub fn external_origin(&self) -> Option<&str> {
        self.hosting.cp.external_origin()
    }

    /// Returns one open Space runtime for integration assertions.
    #[cfg(any(test, feature = "test-support"))]
    pub fn space_server_for_test(&self, space_id: Id) -> Option<Arc<SpaceServer>> {
        self.hosting.spaces.try_lock().ok().and_then(|spaces| {
            spaces
                .get(&space_id)
                .map(|runtime| Arc::clone(&runtime.server))
        })
    }

    /// Opens one Space through the Hosting claim path for failover tests.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_runtime_for_test(
        &self,
        address: &str,
    ) -> Result<Arc<SpaceServer>, StatusCode> {
        self.hosting
            .open_runtime(address)
            .await
            .map(|runtime| runtime.server.clone())
    }

    /// Sets the Gateway used by wake and retry paths in integration tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_gateway_url_for_test(&self, url: String) {
        let _ = self.hosting.gateway_url.set(url);
    }

    /// Stops one local runtime so a failover test can reacquire its lease.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn stop_runtime_for_test(&self, space_id: Id) {
        self.hosting.stop_space_runtime(space_id).await;
    }

    /// Runs one expired-Space purge round for integration assertions.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn purge_expired_spaces_for_test(&self) -> Result<Vec<(Id, String)>, HostingError> {
        self.hosting.purge_expired_spaces().await
    }

    /// Runs one maintenance round for durable-cleanup integration assertions.
    /// Returns `true` when this Pod acquired the maintenance lock and ran the round.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn maintenance_round_for_test(&self) -> Result<bool, HostingError> {
        self.hosting.maintenance_round().await
    }

    /// Stops the listener and every Space this deployment opened.
    pub async fn shutdown(self) {
        // Readiness answers 503 from this instant and the scanners stop, before
        // the first database await can delay the marker. The listener keeps
        // serving the Spaces still held below until they are released.
        self.hosting.cp.begin_shutdown();
        self.maintenance.abort();
        #[cfg(feature = "postgres")]
        if let Some(node) = &self.hosting.cluster_node
            && let Err(error) = node.drain().await
        {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_failed",
                error = %error,
                "the Pod could not persist its draining marker"
            );
        }
        let policy = match self.hosting.cp.proxy.deployment() {
            neha_space::config::DeploymentMode::Local => runtime::DrainPolicy::immediate(),
            // A Cluster handoff leaves the Space to a successor Owner; a
            // Standalone stop has none and must stop its Hosted Workers.
            neha_space::config::DeploymentMode::Cluster => runtime::DrainPolicy::graceful(true),
            neha_space::config::DeploymentMode::Standalone => runtime::DrainPolicy::graceful(false),
        };
        // No new Space opens once `begin_shutdown` ran, so at most the opens
        // already in flight remain. Drain until both maps are empty so the
        // listener never stops while a Space could still be inserted behind
        // it; a round that makes no progress is reported and bounded.
        let mut previous: Vec<Id> = Vec::new();
        let mut handoff_wakes: Vec<JoinHandle<()>> = Vec::new();
        loop {
            let mut spaces = self
                .hosting
                .spaces
                .lock()
                .await
                .keys()
                .copied()
                .collect::<Vec<_>>();
            spaces.extend(self.hosting.opening.lock().await.keys().copied());
            spaces.sort_unstable();
            spaces.dedup();
            if spaces.is_empty() {
                break;
            }
            if spaces == previous {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.drain_incomplete",
                    remaining = spaces.len(),
                    "Spaces remain after a drain round; stopping the listener anyway"
                );
                break;
            }
            previous.clone_from(&spaces);
            // Sixteen Spaces release at once: the per-Space safe-point wait is
            // bounded by the drain policy, not by a rate limit.
            let mut drains = tokio::task::JoinSet::new();
            for id in spaces {
                while drains.len() >= DRAIN_CONCURRENCY {
                    if let Some(Ok(Some(wake))) = drains.join_next().await {
                        handoff_wakes.push(wake);
                    }
                }
                let hosting = Arc::clone(&self.hosting);
                let drain = policy.drain();
                drains.spawn(async move { hosting.drain_space(id, drain).await });
            }
            while let Some(joined) = drains.join_next().await {
                if let Ok(Some(wake)) = joined {
                    handoff_wakes.push(wake);
                }
            }
        }
        // Every Space released: stop accepting new HTTP and let the short
        // in-flight requests finish. The WebSocket handlers already flushed
        // their 1012 when each Space closed, so this wait is only HTTP's.
        self.hosting.cp.stop_listener();
        let mut listener = self.task;
        if tokio::time::timeout(LISTENER_GRACE, &mut listener)
            .await
            .is_err()
        {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.listener_stop_timeout",
                "the listener did not stop within its grace; aborting it"
            );
            listener.abort();
        }
        // Finish any outbound handoff wake requests before the process exits;
        // each request carries a 2-second timeout, and this grace caps the
        // batch so a wedged Gateway can never stall shutdown.
        if !handoff_wakes.is_empty() {
            let mut remaining = handoff_wakes;
            let wait = async {
                for wake in &mut remaining {
                    let _ = wake.await;
                }
            };
            if tokio::time::timeout(HANDOFF_WAKE_GRACE, wait)
                .await
                .is_err()
            {
                for wake in remaining {
                    wake.abort();
                }
            }
        }
        // The fencing monitor ran through the drain; the scans stop last.
        #[cfg(feature = "postgres")]
        if let Some(task) = self.cluster_task {
            task.abort();
            let _ = task.await;
        }
    }
}

impl std::fmt::Debug for RunningHosting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RunningHosting")
            .field("addr", &self.addr)
            .finish()
    }
}

impl DeploymentRuntime {
    /// Builds hosting state without a listener for backend-boundary tests.
    #[cfg(test)]
    pub(crate) fn for_test(config: Config, store: HostStore) -> Arc<Self> {
        let policy = DeploymentPolicy::resolve(
            neha_space::config::DeploymentMode::Local,
            config.multi_space,
            Some(&config.domain),
            config.worker_config.is_some(),
            neha_space::config::containerized_space(),
            None,
        )
        .expect("a test deployment policy");
        let proxy = ProxyConfig::from_env(neha_space::config::DeploymentMode::Local)
            .expect("the local proxy policy");
        let mail_http = mail::build_http_client().expect("a mail client");
        let shared_transport =
            Arc::new(SharedTransport::new(policy.security).expect("the shared HTTP pools"));
        let auth_state = auth_state::local();
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state), "host");
        let external_passkeys = config.external_origin.as_deref().and_then(|origin| {
            security::passkeys(origin, Arc::clone(&auth_state), "host-external")
        });
        let authenticators =
            crate::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security;
        let env_default_space_quota = if matches!(policy.ux_mode, neha_space::config::UxMode::Multi)
        {
            1
        } else {
            0
        };
        let key = [7; 32];
        store.set_subject_key(key);
        let hosting = Arc::new(Self {
            cp: Arc::new(ControlPlane {
                policy,
                storage: config.storage.clone(),
                config,
                host_schema_version: store.schema_version(),
                store,
                space_backend: Arc::new(SqliteSpaceBackend::new(PathBuf::new())),
                key,
                auth_state,
                passkeys,
                external_passkeys,
                authenticators,
                proxy,
                password_work: Arc::new(tokio::sync::Semaphore::new(4)),
                account_changes: tokio::sync::Mutex::new(()),
                mail_http,
                catalog: neha_space::model::catalog::CatalogStore::with_cache(
                    &neha_space::config::CatalogConfig::default(),
                    neha_space::model::catalog::CatalogCache::Memory,
                    security,
                ),
                env_registration_mode: crate::RegistrationMode::InviteOnly,
                env_default_space_quota,
                #[cfg(feature = "postgres")]
                cluster_pool: None,
                space_control: std::sync::Mutex::new(None),
                draining: std::sync::atomic::AtomicBool::new(false),
                shutdown: std::sync::Mutex::new(None),
            }),
            private_roots: neha_space::config::PrivateRoots::default(),
            role: Role::All,
            spaces: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: tokio::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            shared_transport,
            workers_disabled: false,
            unfreeze_timeout: Duration::from_secs(10),
            max_spaces: None,
            gateway_url: std::sync::OnceLock::new(),
            #[cfg(feature = "postgres")]
            cluster_node: None,
            #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
            cluster_test_pool: None,
            #[cfg(any(test, feature = "test-support"))]
            default_reservation_pause: std::sync::Mutex::new(None),
        });
        hosting.install_space_control();
        hosting
    }

    /// Opens the hosting state and serves it on `listener`.
    pub async fn start(
        config: Config,
        listener: TcpListener,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role(config, listener, Role::All).await
    }

    /// Opens hosting state for one request plane.
    pub async fn start_with_role(
        config: Config,
        listener: TcpListener,
        role: Role,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role_and_private_roots(
            config,
            listener,
            role,
            neha_space::config::PrivateRoots::default(),
        )
        .await
    }

    /// Opens hosting state for one request plane and adds the credential
    /// directories a local `stdio` sandbox must deny.
    ///
    /// The deployment root is always denied. A caller that knows where this
    /// machine's Computer and CLI credentials live adds those roots here, so a
    /// host-native `stdio` server in a Standalone Space cannot read them.
    pub async fn start_with_role_and_private_roots(
        config: Config,
        listener: TcpListener,
        role: Role,
        private_roots: neha_space::config::PrivateRoots,
    ) -> Result<RunningHosting, HostingError> {
        let deployment = neha_space::config::DeploymentMode::from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?;
        Self::start_with_role_for_deployment(
            config,
            listener,
            role,
            deployment,
            private_roots,
            None,
        )
        .await
    }

    /// Starts a real Hosting listener with an explicit policy for tests.
    #[cfg(test)]
    pub(crate) async fn start_for_test(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role_for_deployment(
            config,
            listener,
            Role::All,
            deployment,
            neha_space::config::PrivateRoots::default(),
            None,
        )
        .await
    }

    /// Starts a real Hosting listener for tests that need to reach a loopback
    /// endpoint despite the multi-Space egress policy.
    #[cfg(test)]
    pub(crate) async fn start_for_test_with_private_endpoints(
        config: Config,
        listener: TcpListener,
        deployment: neha_space::config::DeploymentMode,
    ) -> Result<RunningHosting, HostingError> {
        Self::start_with_role_for_deployment(
            config,
            listener,
            Role::All,
            deployment,
            neha_space::config::PrivateRoots::default(),
            Some(true),
        )
        .await
    }

    async fn start_with_role_for_deployment(
        mut config: Config,
        listener: TcpListener,
        role: Role,
        deployment: neha_space::config::DeploymentMode,
        private_roots: neha_space::config::PrivateRoots,
        private_endpoints: Option<bool>,
    ) -> Result<RunningHosting, HostingError> {
        reject_legacy_home(&config.root)?;
        let origin = reqwest::Url::parse(config.origin.trim_end_matches('/'))
            .map_err(|error| HostingError::Message(format!("the deployment origin: {error}")))?;
        // A Local Space never listens beyond this machine: its external origin
        // is reached through a proxy the User runs, not by binding the public
        // network in plaintext.
        if deployment == neha_space::config::DeploymentMode::Local
            && !listener.local_addr()?.ip().is_loopback()
        {
            return Err(HostingError::Message(
                "a Local Space is a loopback development listener; NEHA_BIND must name a \
                 loopback address"
                    .to_owned(),
            ));
        }
        config.external_origin = normalize_external_origin(
            config.external_origin,
            deployment,
            config.multi_space,
            &config.origin,
        )?;
        if !matches!(origin.scheme(), "http" | "https")
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
            || !origin.username().is_empty()
            || origin.password().is_some()
        {
            return Err(HostingError::Message(
                "the deployment origin is one http or https origin with no path".to_owned(),
            ));
        }
        if config.domain.is_empty()
            || config.domain.contains('/')
            || config.domain.contains(':')
            || config.domain.contains(' ')
        {
            return Err(HostingError::Message(
                "the deployment domain is a bare host".to_owned(),
            ));
        }
        config.domain = config.domain.trim_end_matches('.').to_ascii_lowercase();
        if config.domain.is_empty() {
            return Err(HostingError::Message(
                "the deployment domain is a bare host".to_owned(),
            ));
        }
        if let Some(mailer) = &mut config.mailer {
            if let MailTransport::Http { url, token } = &mut mailer.transport {
                let parsed = reqwest::Url::parse(url.trim()).map_err(|error| {
                    HostingError::Message(format!("the email gateway URL: {error}"))
                })?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    return Err(HostingError::Message(
                        "the email gateway URL must be an http or https URL".to_owned(),
                    ));
                }
                *url = parsed.to_string();
                if let Some(token) = token {
                    *token = token.trim().to_owned();
                }
            }
            mailer.from = mailer.from.trim().to_owned();
            // The HTTP gateway takes the From value as it is; SMTP needs one
            // parseable mailbox, so an unusable value is refused before the
            // listener serves anything.
            mailer.validate().map_err(HostingError::Message)?;
        }
        config.origin = origin.origin().ascii_serialization();
        let addr = listener.local_addr()?;
        let origin_host = origin.host_str().unwrap_or_default();
        if !origin_host.eq_ignore_ascii_case(&config.domain) {
            return Err(HostingError::Message(
                "the deployment origin's host must be the deployment domain".to_owned(),
            ));
        }
        if origin.scheme() == "http" && (!addr.ip().is_loopback() || !local_http_host(origin_host))
        {
            return Err(HostingError::Message(
                "an http deployment origin is only for a loopback development listener".to_owned(),
            ));
        }
        let max_spaces = match std::env::var("NEHA_MAX_SPACES") {
            Ok(value) if !value.trim().is_empty() => {
                let parsed = value.trim().parse::<u32>().map_err(|_| {
                    HostingError::Message(
                        "NEHA_MAX_SPACES must be a whole number of Spaces".to_owned(),
                    )
                })?;
                (parsed > 0).then_some(parsed)
            }
            _ => None,
        };
        let private_endpoints_override = match private_endpoints {
            Some(allowed) => Some(allowed),
            None => neha_space::config::private_endpoints_override_from_env()
                .map_err(|error| HostingError::Message(error.to_string()))?,
        };
        let env_registration_mode = crate::registration_mode_from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let env_default_space_quota = neha_space::config::default_space_quota_from_env()
            .map_err(|error| HostingError::Message(error.to_string()))?
            .unwrap_or(if config.multi_space { 1 } else { 0 });
        let policy = DeploymentPolicy::resolve(
            deployment,
            config.multi_space,
            Some(&config.domain),
            config.worker_config.is_some(),
            neha_space::config::containerized_space(),
            max_spaces,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?
        .with_private_endpoints(private_endpoints_override);
        validate_cluster_single_origin_origin(deployment, config.multi_space, &origin)?;
        let max_spaces = if config.multi_space {
            max_spaces
        } else {
            Some(1)
        };
        let storage = config.storage.clone();
        neha_space::config::validate_startup_config_with_resources(
            deployment,
            Some(&storage),
            role != Role::Host,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?;
        let proxy = ProxyConfig::from_env(deployment).map_err(HostingError::Message)?;
        if role != Role::Host {
            Self::check_deployment_storage(&storage).await?;
        }
        #[cfg(feature = "postgres")]
        let database = crate::postgres::startup_database_with_resources(
            deployment,
            Some(&storage),
            role != Role::Host,
        )
        .await
        .map_err(|error| HostingError::Message(error.to_string()))?;
        #[cfg(not(feature = "postgres"))]
        if deployment.is_cluster()
            || std::env::var("NEHA_DATABASE_URL").is_ok_and(|value| value.starts_with("postgres"))
        {
            return Err(HostingError::Message(
                "this build has no PostgreSQL backend; rebuild with the postgres feature"
                    .to_owned(),
            ));
        }
        let key = key::HostKeyStore::from_env(&config.root, deployment)?.load_or_create()?;
        #[cfg(feature = "postgres")]
        let mut cluster_node = None;
        #[cfg(feature = "postgres")]
        let mut cluster_pool = None;
        #[cfg(feature = "postgres")]
        let (store, space_backend): (HostStore, Arc<dyn SpaceBackend>) = match database {
            neha_space::postgres::Database::Postgres(pools) => {
                if role != Role::Host {
                    cluster_node = Some(
                        neha_space::postgres::cluster::ClusterNode::start(
                            (*pools.control).clone(),
                            addr.to_string(),
                        )
                        .await
                        .map_err(|error| HostingError::Message(error.to_string()))?,
                    );
                }
                cluster_pool = Some((*pools.business).clone());
                let store = HostStore::open_postgres_with_control(
                    (*pools.business).clone(),
                    (*pools.control).clone(),
                )
                .await?;
                let space_backend: Arc<dyn SpaceBackend> =
                    Arc::new(neha_space::space_backend::postgres::PgSpaceBackend::new(
                        (*pools.business).clone(),
                        (*pools.control).clone(),
                    ));
                (store, space_backend)
            }
            neha_space::postgres::Database::Sqlite => {
                let store = HostStore::open(&config.root).await?;
                let space_backend: Arc<dyn SpaceBackend> =
                    Arc::new(SqliteSpaceBackend::new(config.root.join("spaces")));
                (store, space_backend)
            }
        };
        #[cfg(not(feature = "postgres"))]
        let (store, space_backend): (HostStore, Arc<dyn SpaceBackend>) = {
            let store = HostStore::open(&config.root).await?;
            let space_backend: Arc<dyn SpaceBackend> =
                Arc::new(SqliteSpaceBackend::new(config.root.join("spaces")));
            (store, space_backend)
        };
        store.set_subject_key(key);
        #[cfg(feature = "postgres")]
        let auth_state = match &cluster_pool {
            Some(pool) if deployment.is_cluster() => auth_state::postgres(pool.clone()),
            _ => auth_state::local(),
        };
        #[cfg(not(feature = "postgres"))]
        let auth_state = auth_state::local();
        let mail_http = mail::build_http_client()
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        let shared_transport =
            Arc::new(SharedTransport::new(policy.security).map_err(|error| {
                HostingError::Message(format!("the shared HTTP pools could not be built: {error}"))
            })?);
        let workers_disabled = neha_space::workers::workers_disabled_from_env();
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state), "host");
        let external_passkeys = config.external_origin.as_deref().and_then(|origin| {
            security::passkeys(origin, Arc::clone(&auth_state), "host-external")
        });
        let authenticators =
            crate::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security;
        let hosting = Arc::new(Self {
            cp: Arc::new(ControlPlane {
                policy,
                storage,
                config,
                host_schema_version: store.schema_version(),
                store,
                space_backend,
                key,
                auth_state,
                passkeys,
                external_passkeys,
                authenticators,
                proxy,
                password_work: Arc::new(tokio::sync::Semaphore::new(4)),
                account_changes: tokio::sync::Mutex::new(()),
                mail_http,
                catalog: neha_space::model::catalog::CatalogStore::with_cache(
                    &neha_space::config::CatalogConfig::default(),
                    neha_space::model::catalog::CatalogCache::Memory,
                    security,
                ),
                env_registration_mode,
                env_default_space_quota,
                #[cfg(feature = "postgres")]
                cluster_pool,
                space_control: std::sync::Mutex::new(None),
                draining: std::sync::atomic::AtomicBool::new(false),
                shutdown: std::sync::Mutex::new(None),
            }),
            private_roots,
            role,
            spaces: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: tokio::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            shared_transport,
            workers_disabled,
            unfreeze_timeout: Duration::from_secs(10),
            max_spaces,
            gateway_url: std::sync::OnceLock::new(),
            #[cfg(feature = "postgres")]
            cluster_node,
            #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
            cluster_test_pool: None,
            #[cfg(any(test, feature = "test-support"))]
            default_reservation_pause: std::sync::Mutex::new(None),
        });
        hosting.install_space_control();
        hosting.serve(listener, addr).await
    }

    /// Refuses a permanent File store failure but tolerates a temporary outage.
    pub(crate) async fn check_deployment_storage(storage: &Storage) -> Result<(), HostingError> {
        if matches!(storage, Storage::Local) {
            return Ok(());
        }
        match Blobs::check_storage(storage).await {
            Ok(()) => Ok(()),
            Err(error) if error.is_unavailable() => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.storage.unavailable",
                    storage_kind = neha_space::diagnostics::storage_kind(storage),
                    error_kind = error.kind(),
                    "the File store is temporarily unavailable; the deployment will start"
                );
                Ok(())
            }
            Err(source) => Err(ServerError::FileStore {
                storage: Box::new(storage.clone()),
                kind: source.kind(),
            }
            .into()),
        }
    }

    /// Starts the listener and maintenance tasks for prepared hosting state.
    async fn serve(
        self: Arc<Self>,
        listener: TcpListener,
        addr: SocketAddr,
    ) -> Result<RunningHosting, HostingError> {
        self.validate_single_origin_layout(false).await?;
        let setup_url = if self.role != Role::Space {
            self.prepare_operator_token().await?
        } else {
            None
        };
        self.recover_single_origin_space().await?;
        if self.role != Role::Host {
            self.reconcile_spaces().await?;
        }
        let initialized = self.cp.store.has_accounts().await?;
        self.validate_single_origin_layout(initialized).await?;
        if let Err(error) = self.maintenance_round().await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.maintenance_failed",
                error = %error,
                "Hosting maintenance will be retried"
            );
        }
        let router = self.deployment_router();
        // A stop ends the listener gracefully: short in-flight HTTP finishes
        // instead of being reset by an abort.
        let mut shutdown = self.cp.install_shutdown_signal();
        let task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown.changed().await;
            })
            .await;
        });
        let maintenance_hosting = Arc::downgrade(&self);
        let maintenance = tokio::spawn(async move {
            loop {
                tokio::time::sleep(SPACE_PURGE_INTERVAL).await;
                let Some(hosting) = maintenance_hosting.upgrade() else {
                    break;
                };
                if let Err(error) = hosting.maintenance_round().await {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.maintenance_failed",
                        error = %error,
                        "Hosting maintenance will be retried"
                    );
                }
            }
        });
        #[cfg(feature = "postgres")]
        let cluster_task = {
            let cluster_hosting = Arc::downgrade(&self);
            Some(tokio::spawn(async move {
                let mut ticks = 0_u8;
                loop {
                    let Some(hosting) = cluster_hosting.upgrade() else {
                        break;
                    };
                    if let Err(error) = hosting.cluster_round(ticks.is_multiple_of(5)).await {
                        tracing::warn!(
                            target: "neha::cluster",
                            event = "cluster.maintenance_failed",
                            error = %error,
                            "Cluster maintenance will be retried"
                        );
                    }
                    drop(hosting);
                    ticks = ticks.wrapping_add(1);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }))
        };

        Ok(RunningHosting {
            addr,
            hosting: Arc::clone(&self),
            task,
            maintenance,
            setup_url,
            #[cfg(feature = "postgres")]
            cluster_task,
        })
    }

    /// Starts a real PostgreSQL Cluster Hosting listener for integration tests.
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[allow(clippy::too_many_arguments)]
    pub async fn start_postgres_for_test(
        config: Config,
        listener: TcpListener,
        role: Role,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        host_key: [u8; 32],
        gateway_secret: &str,
        trusted_proxies: &str,
    ) -> Result<RunningHosting, HostingError> {
        let policy = DeploymentPolicy::resolve(
            neha_space::config::DeploymentMode::Cluster,
            config.multi_space,
            Some(&config.domain),
            config.worker_config.is_some(),
            neha_space::config::containerized_space(),
            None,
        )
        .map_err(|error| HostingError::Message(error.to_string()))?;
        let origin = reqwest::Url::parse(&config.origin)
            .map_err(|error| HostingError::Message(format!("the deployment origin: {error}")))?;
        validate_cluster_single_origin_origin(
            neha_space::config::DeploymentMode::Cluster,
            config.multi_space,
            &origin,
        )?;
        let addr = listener.local_addr()?;
        if role != Role::Host {
            Self::check_deployment_storage(&config.storage).await?;
        }
        let proxy = ProxyConfig::cluster_for_test(gateway_secret, trusted_proxies)
            .map_err(HostingError::Message)?;
        let node = if role == Role::Host {
            None
        } else {
            Some(
                neha_space::postgres::cluster::ClusterNode::start(
                    control.clone(),
                    addr.to_string(),
                )
                .await?,
            )
        };
        let store = HostStore::open_postgres_with_control(pool.clone(), control.clone()).await?;
        store.set_subject_key(host_key);
        let space_backend: Arc<dyn SpaceBackend> = Arc::new(
            neha_space::space_backend::postgres::PgSpaceBackend::new(pool.clone(), control.clone()),
        );
        let mail_http = mail::build_http_client()
            .map_err(|_| HostingError::Message("the email could not be sent".to_owned()))?;
        let shared_transport =
            Arc::new(SharedTransport::new(policy.security).map_err(|error| {
                HostingError::Message(format!("the shared HTTP pools could not be built: {error}"))
            })?);
        let workers_disabled = neha_space::workers::workers_disabled_from_env();
        let auth_state = auth_state::postgres(pool.clone());
        let passkeys = security::passkeys(&config.origin, Arc::clone(&auth_state), "host");
        let external_passkeys = config.external_origin.as_deref().and_then(|origin| {
            security::passkeys(origin, Arc::clone(&auth_state), "host-external")
        });
        let authenticators =
            crate::authenticator::Challenges::with_backend(Arc::clone(&auth_state), "host");
        let security = policy.security;
        let env_default_space_quota = if matches!(policy.ux_mode, neha_space::config::UxMode::Multi)
        {
            1
        } else {
            0
        };
        let hosting = Arc::new(Self {
            cp: Arc::new(ControlPlane {
                policy,
                storage: config.storage.clone(),
                config,
                host_schema_version: store.schema_version(),
                store,
                space_backend,
                key: host_key,
                auth_state,
                passkeys,
                external_passkeys,
                authenticators,
                proxy,
                password_work: Arc::new(tokio::sync::Semaphore::new(4)),
                account_changes: tokio::sync::Mutex::new(()),
                mail_http,
                catalog: neha_space::model::catalog::CatalogStore::with_cache(
                    &neha_space::config::CatalogConfig::default(),
                    neha_space::model::catalog::CatalogCache::Memory,
                    security,
                ),
                env_registration_mode: crate::RegistrationMode::InviteOnly,
                env_default_space_quota,
                cluster_pool: Some(pool.clone()),
                space_control: std::sync::Mutex::new(None),
                draining: std::sync::atomic::AtomicBool::new(false),
                shutdown: std::sync::Mutex::new(None),
            }),
            private_roots: neha_space::config::PrivateRoots::default(),
            role,
            spaces: tokio::sync::Mutex::new(HashMap::new()),
            opening: tokio::sync::Mutex::new(HashMap::new()),
            shutdowns: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanups: tokio::sync::Mutex::new(HashMap::new()),
            member_cleanup_tasks: tokio::sync::Mutex::new(HashSet::new()),
            restores: tokio::sync::Mutex::new(HashMap::new()),
            control_retries: tokio::sync::Mutex::new(std::collections::VecDeque::new()),
            directory_syncs: tokio::sync::Mutex::new(HashMap::new()),
            transfer_locks: tokio::sync::Mutex::new(HashMap::new()),
            pending_directory_syncs: std::sync::Mutex::new(BTreeSet::new()),
            directory_drift: std::sync::Mutex::new(DirectoryDriftState::default()),
            invitation_refreshes: std::sync::Mutex::new(HashSet::new()),
            default_space_lock: tokio::sync::Mutex::new(()),
            shared_transport,
            workers_disabled,
            unfreeze_timeout: Duration::from_secs(2),
            max_spaces: None,
            gateway_url: std::sync::OnceLock::new(),
            cluster_node: node,
            #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
            cluster_test_pool: Some((pool, control)),
            #[cfg(any(test, feature = "test-support"))]
            default_reservation_pause: std::sync::Mutex::new(None),
        });
        hosting.install_space_control();
        hosting.serve(listener, addr).await
    }

    /// Returns the per-Space in-process directory sync lock, pruning released
    /// entries so arbitrary Space identifiers cannot grow the table.
    pub(super) async fn directory_sync_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.directory_syncs.lock().await;
        if let Some(lock) = locks.get(&space_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(space_id, Arc::downgrade(&lock));
        lock
    }

    /// Returns the per-Space in-process ownership-transfer / departure lock.
    pub(super) async fn transfer_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.transfer_locks.lock().await;
        if let Some(lock) = locks.get(&space_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(space_id, Arc::downgrade(&lock));
        lock
    }

    pub(super) fn mark_directory_sync_pending(&self, space_id: Id) {
        if let Ok(mut pending) = self.pending_directory_syncs.lock() {
            pending.insert(space_id);
        }
    }

    pub(super) fn clear_directory_sync_pending(&self, space_id: Id) {
        if let Ok(mut pending) = self.pending_directory_syncs.lock() {
            pending.remove(&space_id);
        }
    }

    pub(super) fn cluster_fenced_or_draining(&self) -> bool {
        if self.cp.is_shutting_down() {
            return true;
        }
        #[cfg(feature = "postgres")]
        {
            self.cluster_node
                .as_ref()
                .is_some_and(|node| node.is_fenced() || node.is_draining())
        }
        #[cfg(not(feature = "postgres"))]
        {
            false
        }
    }

    #[cfg(feature = "postgres")]
    pub(super) fn cluster_drift_reconcile_due(&self) -> bool {
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_cluster_run
            .is_none_or(|last| last.elapsed() >= DIRECTORY_DRIFT_CLUSTER_INTERVAL)
    }

    #[cfg(feature = "postgres")]
    pub(super) fn mark_cluster_drift_reconcile_ran(&self) {
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_cluster_run = Some(std::time::Instant::now());
    }

    /// Retries Space directory syncs that previously failed after a Record
    /// commit (`UserSetRole` / `UserTransfer`), so failed syncs converge
    /// automatically in the background without requiring client retry.
    pub(super) async fn retry_pending_directory_syncs(&self) {
        let pending = match self.pending_directory_syncs.lock() {
            Ok(mut set) => std::mem::take(&mut *set),
            Err(_) => return,
        };
        for space_id in pending {
            match self.sync_space_id(space_id).await {
                Ok(()) | Err(HostingError::NotFound(_)) => {}
                Err(error) => {
                    self.mark_directory_sync_pending(space_id);
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.directory_sync_retry_failed",
                        space = %space_id,
                        error = %error,
                        "a pending Space directory sync will be retried"
                    );
                }
            }
        }
    }

    /// Detects active Spaces whose persisted `directory_synced_seq` lags their
    /// Space Record roster watermark (for example after a Pod crashed between
    /// Record commit and Host sync) and reconciles a bounded slice per round so
    /// large Clusters converge smoothly without stalling the watchdog loop.
    pub(super) async fn reconcile_drifted_space_directories(&self) {
        if self.cluster_fenced_or_draining() {
            return;
        }
        let spaces = match self.cp.store.spaces_by_status("active").await {
            Ok(spaces) => spaces,
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.directory_drift_scan_failed",
                    error = %error,
                    "could not list active Spaces for directory drift recovery"
                );
                return;
            }
        };
        let mut active: Vec<HostSpace> = spaces
            .into_iter()
            .filter(|space| space.deleted_at.is_none())
            .collect();
        if active.is_empty() {
            self.directory_drift
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .next_cursor = None;
            return;
        }
        active.sort_by_key(|space| space.id);
        let cursor = self
            .directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .next_cursor;
        let start_idx = match cursor {
            Some(after) => {
                let idx = active.partition_point(|space| space.id <= after);
                if idx >= active.len() { 0 } else { idx }
            }
            None => 0,
        };
        let scan_len = active.len().min(DIRECTORY_DRIFT_SCAN_LIMIT);
        let window: Vec<HostSpace> = (0..scan_len)
            .map(|offset| active[(start_idx + offset) % active.len()].clone())
            .collect();

        let open_seqs: HashMap<Id, Seq> = self
            .spaces
            .try_lock()
            .ok()
            .map(|spaces| {
                spaces
                    .iter()
                    .filter(|(_, runtime)| runtime.server.is_live_owner())
                    .map(|(id, runtime)| (*id, runtime.server.roster_seq()))
                    .collect()
            })
            .unwrap_or_default();

        let mut cold_ids = Vec::new();
        for space in &window {
            #[cfg(any(test, feature = "test-support"))]
            if has_offline_directory_pause(space.id) {
                continue;
            }
            if !open_seqs.contains_key(&space.id) {
                cold_ids.push(space.id);
            }
        }
        let cold_watermarks = if cold_ids.is_empty() {
            HashMap::new()
        } else {
            match self.cp.space_backend.roster_watermarks(&cold_ids).await {
                Ok(watermarks) => watermarks,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.directory_drift_watermark_failed",
                        error = %error,
                        "could not read Space roster watermarks for drift recovery"
                    );
                    HashMap::new()
                }
            }
        };

        let mut drifted = Vec::new();
        for space in &window {
            #[cfg(any(test, feature = "test-support"))]
            if has_offline_directory_pause(space.id) {
                continue;
            }
            if let Some(&roster_seq) = open_seqs.get(&space.id) {
                if roster_seq > Seq::ZERO
                    && space
                        .directory_synced_seq
                        .is_none_or(|synced| synced < roster_seq)
                {
                    drifted.push(space.clone());
                }
            } else if let Some(&watermark) = cold_watermarks.get(&space.id)
                && watermark > Seq::ZERO
                && space.directory_synced_seq != Some(watermark)
            {
                drifted.push(space.clone());
            }
        }

        let mut stopped_before: Option<Id> = None;
        for (synced_count, space) in drifted.into_iter().enumerate() {
            if self.cluster_fenced_or_draining() || synced_count >= DIRECTORY_DRIFT_SYNC_LIMIT {
                stopped_before = Some(space.id);
                break;
            }
            if let Err(error) = self.sync_space(&space).await
                && !matches!(error, HostingError::NotFound(_))
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.directory_drift_reconcile_failed",
                    space = %space.id,
                    error = %error,
                    "a drifted Space directory will be retried"
                );
            }
        }

        let next_cursor = if let Some(resume_id) = stopped_before {
            let pos = active.partition_point(|space| space.id < resume_id);
            pos.checked_sub(1).map(|idx| active[idx].id)
        } else if active.len() > DIRECTORY_DRIFT_SCAN_LIMIT {
            window.last().map(|space| space.id)
        } else {
            None
        };
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .next_cursor = next_cursor;
    }

    /// Repairs mismatched local `accounts.role` rows against the authoritative
    /// Space Record without performing any writes when already in sync.
    pub(super) async fn repair_local_identity_roles(
        &self,
        server: &Arc<neha_space::server::SpaceServer>,
    ) -> Result<(), HostingError> {
        let roles = {
            let state = server
                .state
                .read()
                .map_err(|_| HostingError::Message("the Space state is unavailable".to_owned()))?;
            state
                .users
                .values()
                .map(|user| (user.id, user.role))
                .collect::<Vec<_>>()
        };
        Self::repair_local_identity_roles_for(server, &roles).await
    }

    async fn repair_local_identity_roles_for(
        server: &Arc<neha_space::server::SpaceServer>,
        roles: &[(Id, neha::role::Role)],
    ) -> Result<(), HostingError> {
        let stored_roles = server
            .identity
            .account_roles()
            .await
            .map_err(HostingError::Identity)?;
        for (account, role) in roles {
            if stored_roles.get(account) != Some(role) {
                server
                    .identity
                    .set_role(*account, *role)
                    .await
                    .map_err(HostingError::Identity)?;
            }
        }
        Ok(())
    }

    /// Writes one Space's current Owner and roles from its Record into the
    /// host database. The delegated subject is the only local-to-host key.
    pub(super) async fn sync_directory(
        &self,
        space: &HostSpace,
        server: &Arc<neha_space::server::SpaceServer>,
    ) -> Result<(), HostingError> {
        let _ = self.sync_directory_inner(space, server, None).await?;
        Ok(())
    }

    async fn sync_directory_inner(
        &self,
        space: &HostSpace,
        server: &Arc<neha_space::server::SpaceServer>,
        transfer_lock: Option<store::HostSpaceTransferLock>,
    ) -> Result<bool, HostingError> {
        #[cfg(any(test, feature = "test-support"))]
        if take_directory_sync_failure(space.id) {
            return Err(HostingError::Unavailable(
                "the Space directory sync failed; retry the command".to_owned(),
            ));
        }
        if !server.is_live_owner() {
            return Err(HostingError::Unavailable(
                "this process no longer owns this Space".to_owned(),
            ));
        }
        let current_roster_seq = server.roster_seq();
        if transfer_lock.is_none()
            && current_roster_seq > Seq::ZERO
            && space
                .directory_synced_seq
                .is_some_and(|synced| synced >= current_roster_seq)
        {
            self.clear_directory_sync_pending(space.id);
            return Ok(false);
        }
        // A slow older snapshot must not overwrite a newer role or Owner.
        let serial = self.directory_sync_lock(space.id).await;
        let _serial = serial.lock().await;
        if !server.is_live_owner() {
            return Err(HostingError::Unavailable(
                "this process no longer owns this Space".to_owned(),
            ));
        }
        let has_transfer_lock = transfer_lock.is_some();
        let directory_lock = match transfer_lock {
            Some(lock) => {
                self.cp
                    .store
                    .upgrade_transfer_to_directory_lock(lock, space.id)
                    .await?
            }
            None => self.cp.store.lock_space_directory(space.id).await?,
        };
        let fresh_space = self
            .cp
            .store
            .space(space.id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let (roles, roster_seq) = server
            .roster_snapshot()
            .map_err(|message| HostingError::Message(message.to_owned()))?;
        if !has_transfer_lock
            && roster_seq > Seq::ZERO
            && fresh_space
                .directory_synced_seq
                .is_some_and(|synced| synced >= roster_seq)
        {
            self.clear_directory_sync_pending(space.id);
            return Ok(false);
        }
        // The Record is authoritative. A role append could have committed
        // while the identity write failed; repair only mismatched local roles
        // before the host directory is built from them.
        Self::repair_local_identity_roles_for(server, &roles).await?;
        let delegated = server
            .identity
            .delegated_accounts(neha_space::server::DELEGATED_ISSUER)
            .await?;
        let (owner, directory) = self
            .cp
            .resolve_space_directory(
                space.id,
                Some(fresh_space.owner_account_id),
                &roles,
                &delegated,
            )
            .await?;
        let Some(owner) = owner else {
            return Err(HostingError::Message(
                "the Space Record has no Owner".to_owned(),
            ));
        };
        self.cp
            .store
            .apply_space_directory_locked(
                directory_lock,
                space.id,
                owner,
                &directory,
                self.cp.directory_operator_owner(owner),
                (roster_seq > Seq::ZERO).then_some(roster_seq),
            )
            .await?;
        self.clear_directory_sync_pending(space.id);
        Ok(true)
    }

    /// Reconciles one Space from its runtime when open and uncontended, or
    /// from its durable Record otherwise, returning whether a directory sync
    /// write was executed.
    ///
    /// Uses `try_lock` on `self.spaces` so management actions (such as delete
    /// during a concurrent open) never stall waiting for `self.spaces` when
    /// the offline backend can read the durable Record directly.
    pub(crate) async fn sync_space_checked(&self, space: &HostSpace) -> Result<bool, HostingError> {
        let runtime = self
            .spaces
            .try_lock()
            .ok()
            .and_then(|spaces| spaces.get(&space.id).cloned());
        match runtime {
            Some(runtime) => {
                self.sync_directory_inner(space, &runtime.server, None)
                    .await
            }
            None => self.cp.sync_directory_offline_inner(space, None).await,
        }
    }

    /// Reconciles a batch of Spaces using local open runtimes and one batched
    /// cold watermark read so only stale Spaces take locks or perform writes.
    pub(crate) async fn sync_spaces_batch(
        &self,
        spaces: &mut [HostSpace],
    ) -> Result<(), HostingError> {
        if spaces.is_empty() {
            return Ok(());
        }
        let open_runtimes: HashMap<Id, Arc<SpaceRuntime>> = self
            .spaces
            .try_lock()
            .ok()
            .map(|guard| {
                spaces
                    .iter()
                    .filter_map(|space| {
                        guard
                            .get(&space.id)
                            .map(|runtime| (space.id, Arc::clone(runtime)))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut needs_sync = Vec::new();
        let mut cold_candidates = Vec::new();

        for (idx, space) in spaces.iter().enumerate() {
            #[cfg(any(test, feature = "test-support"))]
            if has_directory_sync_failure(space.id) || has_offline_directory_pause(space.id) {
                needs_sync.push(idx);
                continue;
            }
            if let Some(runtime) = open_runtimes.get(&space.id) {
                let current_roster_seq = runtime.server.roster_seq();
                if runtime.server.is_live_owner()
                    && current_roster_seq > Seq::ZERO
                    && space
                        .directory_synced_seq
                        .is_some_and(|synced| synced >= current_roster_seq)
                {
                    self.clear_directory_sync_pending(space.id);
                } else {
                    needs_sync.push(idx);
                }
            } else if let Some(synced_seq) = space.directory_synced_seq {
                cold_candidates.push((idx, space.id, synced_seq));
            } else {
                needs_sync.push(idx);
            }
        }

        if !cold_candidates.is_empty() {
            let cold_ids: Vec<Id> = cold_candidates.iter().map(|(_, id, _)| *id).collect();
            let watermarks = self.cp.space_backend.roster_watermarks(&cold_ids).await?;
            for (idx, space_id, synced_seq) in cold_candidates {
                if watermarks
                    .get(&space_id)
                    .is_some_and(|&watermark| watermark > Seq::ZERO && watermark == synced_seq)
                {
                    self.clear_directory_sync_pending(space_id);
                } else {
                    needs_sync.push(idx);
                }
            }
        }

        for idx in needs_sync {
            let synced = self.sync_space_checked(&spaces[idx]).await?;
            if synced && let Some(fresh) = self.cp.store.space(spaces[idx].id).await? {
                spaces[idx] = fresh;
            }
        }
        Ok(())
    }

    /// Reconciles one Space from its runtime when open, or from its Record
    /// when cold. Owner-sensitive host requests call this before authorizing.
    pub(crate) async fn sync_space(&self, space: &HostSpace) -> Result<(), HostingError> {
        let _ = self.sync_space_checked(space).await?;
        Ok(())
    }

    /// Reconciles one Space by id.
    pub(crate) async fn sync_space_id(&self, space_id: Id) -> Result<(), HostingError> {
        let space = self
            .cp
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.sync_space(&space).await
    }

    /// Reconciles one Space by id, upgrading a caller's held transfer lock into
    /// the directory lock on the same database transaction.
    pub(super) async fn sync_space_id_with_transfer_lock(
        &self,
        space_id: Id,
        transfer_lock: store::HostSpaceTransferLock,
    ) -> Result<(), HostingError> {
        let space = self
            .cp
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let runtime = self.spaces.lock().await.get(&space_id).cloned();
        match runtime {
            Some(runtime) => {
                let _ = self
                    .sync_directory_inner(&space, &runtime.server, Some(transfer_lock))
                    .await?;
                Ok(())
            }
            None => {
                let _ = self
                    .cp
                    .sync_directory_offline_inner(&space, Some(transfer_lock))
                    .await?;
                Ok(())
            }
        }
    }

    /// Returns the local path of a Space.
    pub fn space_path(&self, id: Id) -> PathBuf {
        self.cp.config.root.join("spaces").join(id.to_string())
    }

    /// The deployment-level roots a host-native `stdio` server must not read.
    ///
    /// Every Hosted Space home lives below the deployment root, and the
    /// Control Plane's host key and databases live beside it under
    /// `<root>/host`. A `stdio` server that may run in a non-containerized
    /// Standalone Space is therefore fenced from the deployment root as well
    /// as from its own Space home.
    fn stdio_private_roots(&self) -> neha_space::config::PrivateRoots {
        let mut roots = vec![self.cp.config.root.clone()];
        roots.extend(self.private_roots.roots().iter().cloned());
        neha_space::config::PrivateRoots::resolved(roots, self.private_roots.is_complete())
    }

    /// Returns the root domain's router: Control Plane endpoints plus the
    /// Space-lifecycle endpoints that need this runtime.
    pub(crate) fn router(self: &Arc<Self>) -> Router {
        space_routes::with_common_layers(
            routes::router(Arc::clone(&self.cp)).merge(space_routes::router(Arc::clone(self))),
        )
    }

    /// Returns the router that dispatches the root domain and its Spaces.
    fn deployment_router(self: &Arc<Self>) -> Router {
        Router::new()
            .fallback(Self::dispatch)
            .with_state(Arc::clone(self))
    }

    /// The explicit readiness answer before the default Space exists.
    fn setup_required_response() -> Response {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; charset=utf-8",
            )],
            "setup required",
        )
            .into_response()
    }

    async fn dispatch(
        State(hosting): State<Arc<Hosting>>,
        ConnectInfo(peer): ConnectInfo<SocketAddr>,
        request: Request<Body>,
    ) -> Response {
        let path = request.uri().path();
        if path == "/internal" || path.starts_with("/internal/") {
            // The internal control surface exists only on Cluster Space Pods,
            // behind the signed Gateway. A Local or Standalone deployment has
            // no Gateway in front of it and applies its owner's control
            // in-process, so the routes are absent rather than reachable by
            // any loopback request.
            if hosting.role == Role::Host || !hosting.cp.proxy.deployment().is_cluster() {
                return StatusCode::NOT_FOUND.into_response();
            }
            let allowed = hosting.cp.proxy.internal_allowed(
                peer.ip(),
                request.method(),
                request.uri(),
                request.headers(),
            );
            if !allowed {
                return StatusCode::FORBIDDEN.into_response();
            }
            if request.method() == axum::http::Method::POST
                && let Some(id) = request
                    .uri()
                    .path()
                    .strip_prefix("/internal/spaces/")
                    .and_then(|path| path.strip_suffix("/wake"))
            {
                let Ok(id) = id.parse::<Id>() else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                tracing::info!(
                    target: "neha::cluster",
                    event = "cluster.wake.received",
                    space = %id,
                    "a Space Pod received an internal wake request"
                );
                return match hosting.wake_space_local(id).await {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(HostingError::OwnerMoved) => hosting.owner_moved_response(id).await,
                    Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
            }
            if request.method() == axum::http::Method::POST
                && let Some(id) = request
                    .uri()
                    .path()
                    .strip_prefix("/internal/spaces/")
                    .and_then(|path| path.strip_suffix("/unfreeze"))
            {
                let Ok(id) = id.parse::<Id>() else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                return match hosting.unfreeze_space_local(id).await {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(HostingError::OwnerMoved) => hosting.owner_moved_response(id).await,
                    Err(HostingError::NotFound(_)) => StatusCode::NOT_FOUND.into_response(),
                    Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
            }
            return hosting.handle_control_request(request).await;
        }
        let Some(host) = request
            .headers()
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let host_name = host.split(':').next().unwrap_or(&host);
        if let AddressMode::SingleOrigin { default_address } = &hosting.cp.policy.address_mode {
            let Ok(origin) = reqwest::Url::parse(&hosting.cp.config.origin) else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            let external_host = hosting.cp.external_origin().is_some_and(|external| {
                neha_space::server::same_authority(external, &host, "https")
            });
            if !single_origin_host(&host, &origin) && !external_host {
                let local_redirect = !hosting.cp.policy.security.require_email
                    && origin.scheme() == "http"
                    && origin.host_str() == Some(local_domain(&hosting.cp.config.root).as_str())
                    && neha_space::server::loopback_host(&host);
                if local_redirect {
                    let path = request
                        .uri()
                        .path_and_query()
                        .map_or_else(|| "/".to_owned(), |value| value.as_str().to_owned());
                    let location =
                        format!("{}{}", hosting.cp.config.origin.trim_end_matches('/'), path);
                    return (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(axum::http::header::LOCATION, location)],
                    )
                        .into_response();
                }
                return StatusCode::NOT_FOUND.into_response();
            }
            let path = request.uri().path();
            let space_metrics = path == "/metrics"
                && (hosting.role == Role::Space || !hosting.cp.proxy.deployment().is_cluster());
            let host_plane = path == "/api/host"
                || path.starts_with("/api/host/")
                || matches!(path, "/healthz" | "/readyz")
                || (path == "/metrics" && !space_metrics);
            if host_plane {
                if hosting.role == Role::Space {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let is_api = path == "/api" || path.starts_with("/api/");
            if hosting.role == Role::Host {
                if is_api {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let default = match hosting.cp.store.space_by_address(default_address).await {
                Ok(Some(space)) => space,
                Ok(None) => {
                    if matches!(path, "/readyz" | "/metrics") {
                        return Self::setup_required_response();
                    }
                    if path == "/api" || path.starts_with("/api/") {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    return match hosting.router().oneshot(request).await {
                        Ok(response) => response,
                        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    };
                }
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
            let active = default.deleted_at.is_none() && default.status == "active";
            if !active && matches!(path, "/readyz" | "/metrics") {
                return Self::setup_required_response();
            }
            if !active && is_api {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if !active {
                return match hosting.router().oneshot(request).await {
                    Ok(response) => response,
                    Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                };
            }
            let runtime = match hosting.space(default_address).await {
                Ok(runtime) => runtime,
                Err(status) => {
                    if status == StatusCode::MISDIRECTED_REQUEST {
                        return hosting.owner_moved_response(default.id).await;
                    }
                    return status.into_response();
                }
            };
            return match runtime.router().oneshot(request).await {
                Ok(response) => {
                    if response.status() == StatusCode::SERVICE_UNAVAILABLE
                        && runtime.is_draining_store_closed()
                        && !hosting.pod_is_fenced()
                        && hosting.wait_for_draining_close(&runtime).await
                            == StatusCode::MISDIRECTED_REQUEST
                    {
                        return hosting.owner_moved_response(default.id).await;
                    }
                    response
                }
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        if host_name == hosting.cp.config.domain {
            if hosting.role == Role::Space {
                return StatusCode::NOT_FOUND.into_response();
            }
            return match hosting.router().oneshot(request).await {
                Ok(response) => response,
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };
        }
        let suffix = format!(".{}", hosting.cp.config.domain);
        let Some(address) = host_name.strip_suffix(&suffix) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if hosting.role == Role::Host {
            #[cfg(feature = "postgres")]
            {
                let space = match hosting.cp.store.space_by_address(address).await {
                    Ok(space) => space,
                    Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                };
                let owner = if let Some(space) = space.as_ref() {
                    hosting.owner_address(space.id).await
                } else {
                    None
                };
                return if space.is_some() {
                    // A known Owner moves the request there; a Space that was
                    // just released answers bare 421 until the new Owner
                    // claims it, never 503.
                    Self::owner_moved_response_with(owner)
                } else {
                    StatusCode::NOT_FOUND.into_response()
                };
            }
            #[cfg(not(feature = "postgres"))]
            return StatusCode::NOT_FOUND.into_response();
        }
        let runtime = match hosting.space(address).await {
            Ok(runtime) => runtime,
            Err(status) => {
                #[cfg(feature = "postgres")]
                if status == StatusCode::MISDIRECTED_REQUEST {
                    let space = match hosting.cp.store.space_by_address(address).await {
                        Ok(space) => space,
                        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    };
                    let owner = if let Some(space) = space.as_ref() {
                        hosting.owner_address(space.id).await
                    } else {
                        None
                    };
                    return Self::owner_moved_response_with(owner);
                }
                return status.into_response();
            }
        };
        match runtime.router().oneshot(request).await {
            Ok(response) => {
                if response.status() == StatusCode::SERVICE_UNAVAILABLE
                    && runtime.is_draining_store_closed()
                    && !hosting.pod_is_fenced()
                    && hosting.wait_for_draining_close(&runtime).await
                        == StatusCode::MISDIRECTED_REQUEST
                {
                    if let Ok(space_id) = runtime.space_id().parse::<Id>() {
                        return hosting.owner_moved_response(space_id).await;
                    }
                    return Self::owner_moved_response_with(None);
                }
                response
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }

    /// Builds the canonical 421 answer for an internal activation request.
    async fn owner_moved_response(&self, space_id: Id) -> Response {
        #[cfg(feature = "postgres")]
        return Self::owner_moved_response_with(self.owner_address(space_id).await);
        #[cfg(not(feature = "postgres"))]
        {
            let _ = space_id;
            Self::owner_moved_response_with(None)
        }
    }

    /// Builds the standard `421` that moves a Space request to its Owner.
    ///
    /// A known Owner travels in `X-Neha-Owner-Addr`; a Space that was just
    /// released has no Owner yet and answers bare `421`. `503` is never the
    /// fallback here: the Space is not failing, the request is at the wrong
    /// Pod, and the Gateway retries it at the new Owner.
    fn owner_moved_response_with(owner: Option<String>) -> Response {
        match owner {
            Some(address) => (
                StatusCode::MISDIRECTED_REQUEST,
                [(
                    "x-neha-owner-addr",
                    axum::http::HeaderValue::from_str(&address)
                        .unwrap_or_else(|_| axum::http::HeaderValue::from_static("")),
                )],
            )
                .into_response(),
            None => StatusCode::MISDIRECTED_REQUEST.into_response(),
        }
    }

    async fn prepare_operator_token(&self) -> Result<Option<String>, HostingError> {
        if self.cp.store.has_accounts().await? {
            return Ok(None);
        }
        let token = match std::env::var("NEHA_OPERATOR_TOKEN") {
            Ok(token) if !token.trim().is_empty() => token.trim().to_owned(),
            _ => store::random_token(),
        };
        let hash = store::hash_token(&token);
        let expires = Timestamp::now().as_microseconds()
            + i64::try_from(OPERATOR_TOKEN_TTL.as_micros()).unwrap_or(86_400_000_000);
        self.cp.store.create_operator_token(&hash, expires).await?;
        if matches!(
            self.cp.policy.address_mode,
            AddressMode::SingleOrigin { .. }
        ) {
            return Ok(Some(format!("{}/setup#{token}", self.cp.config.origin)));
        }
        let path = self.cp.config.root.join("host").join(OPERATOR_TOKEN_FILE);
        let _ = std::fs::remove_file(&path);
        key::write_private(&path, token.as_bytes())?;
        println!(
            "Operator setup: open {}/setup and use the one-time token in {}",
            self.cp.public_origin(),
            path.display()
        );

        Ok(None)
    }

    /// Pauses this instance's next default-Space reservation after its row commits.
    #[cfg(any(test, feature = "test-support"))]
    #[allow(dead_code)]
    pub(crate) fn pause_default_reservation_for_test(&self) -> OpenPause {
        let pause = (
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        );
        *self
            .default_reservation_pause
            .lock()
            .expect("default reservation pause lock") = Some(pause.clone());
        pause
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn pause_default_reservation(&self) {
        let pause = self
            .default_reservation_pause
            .lock()
            .ok()
            .and_then(|mut pause| pause.take());
        if let Some((reached, release)) = pause {
            reached.notify_one();
            tokio::time::timeout(Duration::from_secs(10), release.notified())
                .await
                .expect("the default-Space reservation pause was not released");
        }
    }

    /// Creates or finishes the default Space for an Operator Account.
    pub(super) async fn ensure_default_space(
        self: &Arc<Self>,
        owner: &HostAccount,
    ) -> Result<HostSpace, HostingError> {
        let _default = self.default_space_lock.lock().await;
        let AddressMode::SingleOrigin { default_address } = &self.cp.policy.address_mode else {
            return Err(HostingError::Message(
                "this deployment has no default Space".to_owned(),
            ));
        };
        if let Some(space) = self.cp.store.space_by_address(default_address).await? {
            if space.status == "creating" {
                if self.role == Role::Host && self.cp.proxy.deployment().is_cluster() {
                    self.finish_cold_space(&space, owner).await?;
                    return self
                        .cp
                        .store
                        .space(space.id)
                        .await?
                        .ok_or(HostingError::NotFound("no such Space"));
                }
                let runtime = self.open_space(&space).await?;
                let mut spaces = self.spaces.lock().await;
                // Default activation bypasses the routing admission: a stop
                // that began during the open must not publish this runtime.
                if let Some(error) = self.stopped_opening() {
                    drop(spaces);
                    self.abort_stopped_hosted(space.id, &runtime).await;
                    return Err(error);
                }
                if let Err(error) = self.cp.store.activate_space(space.id).await {
                    drop(spaces);
                    runtime.abort().await;
                    return Err(error.into());
                }
                spaces.insert(space.id, runtime);
                return self
                    .cp
                    .store
                    .space(space.id)
                    .await?
                    .ok_or(HostingError::NotFound("no such Space"));
            }
            return Ok(space);
        }
        let name = if owner.display_name.trim().is_empty() {
            "Neha".to_owned()
        } else {
            owner.display_name.trim().to_owned()
        };
        self.create_space_inner(owner, &name, Some(default_address), true)
            .await
    }

    /// Repairs a crash between Operator creation and default-Space activation.
    async fn recover_single_origin_space(self: &Arc<Self>) -> Result<(), HostingError> {
        if !self.cp.single_origin() || !self.cp.store.has_accounts().await? {
            return Ok(());
        }
        let owner = self.cp.store.operator_account().await?.ok_or_else(|| {
            HostingError::Message("the deployment has no Operator Account".to_owned())
        })?;
        let space = self.ensure_default_space(&owner).await?;
        if self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local {
            self.open_runtime(&space.address).await.map_err(|status| {
                HostingError::Unavailable(format!("the default Space returned {status}"))
            })?;
        }
        Ok(())
    }

    /// Refuses a SingleOrigin Host directory that does not describe its one
    /// default Space, while allowing the empty and reserved bootstrap states.
    async fn validate_single_origin_layout(&self, initialized: bool) -> Result<(), HostingError> {
        if !self.cp.single_origin() {
            return Ok(());
        }
        let rows = self.cp.store.all_space_rows().await?;
        if rows.is_empty() && !initialized {
            return Ok(());
        }
        let valid = rows.len() == 1
            && rows[0].address == neha_space::config::DEFAULT_SPACE_ADDRESS
            && rows[0].deleted_at.is_none()
            && (rows[0].status == "active" || (!initialized && rows[0].status == "creating"));
        if valid {
            return Ok(());
        }
        let found = rows
            .iter()
            .map(|space| format!("{} ({})", space.address, space.status))
            .collect::<Vec<_>>()
            .join(", ");
        Err(HostingError::Message(format!(
            "invalid single-Space layout: expected exactly one active default Space; found {found}"
        )))
    }

    /// Joins the default Space in `SingleOrigin`, or creates a personal Space
    /// when `space_quota >= 1` in `Subdomain`, returning the URL to open.
    async fn complete_open_onboarding(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
    ) -> Option<String> {
        if self.cp.single_origin() {
            let Ok(Some(space_id)) = self.cp.default_space_id().await else {
                return None;
            };
            if self
                .cp
                .store
                .add_space_member(space_id, account.id)
                .await
                .is_err()
            {
                return None;
            }
            // Retry with a disambiguated suffix if another Member already holds
            // the same display name so open sign-up never stalls on a collision.
            let mut candidate: Option<String> = None;
            for attempt in 0..8 {
                match self
                    .enter_space_named(account, session, space_id, candidate.as_deref())
                    .await
                {
                    Ok(url) => return Some(url),
                    Err(HostingError::SpaceNameTaken) => {
                        candidate = Some(disambiguate_name(&account.display_name, attempt + 2));
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.open_signup.space_join_failed",
                            account = %account.id,
                            space = %space_id,
                            error = %error,
                            "could not enter default Space after open registration"
                        );
                        return None;
                    }
                }
            }
            return None;
        }
        if account.space_quota == 0 {
            return None;
        }
        let space_name = personal_space_name(&account.display_name);
        match self.create_space(account, &space_name, None).await {
            Ok(space) => self.enter_space(account, session, space.id).await.ok(),
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.open_signup.space_create_failed",
                    account = %account.id,
                    error = %error,
                    "could not create default personal Space after open registration"
                );
                None
            }
        }
    }

    /// Broadcasts one committed Session revocation to its Account's Spaces.
    async fn notify_revoked_sessions(
        &self,
        space_ids: &[Id],
        revoked: &SessionRevocation,
        stop_work: bool,
    ) -> Result<(), HostingError> {
        let mut space_ids = space_ids.to_vec();
        space_ids.sort_unstable();
        space_ids.dedup();
        let account_spaces: HashSet<Id> = space_ids.iter().copied().collect();
        let mut failure = None;
        for space_id in space_ids {
            for session_id in &revoked.sessions {
                if let Err(error) = self
                    .deliver_control(ControlRequest::SessionRevoke {
                        space_id,
                        account_id: revoked.account_id,
                        session_id: *session_id,
                        stop_work,
                    })
                    .await
                {
                    failure.get_or_insert(error);
                }
            }
        }
        for (space_id, session_id) in &revoked.credentials {
            if account_spaces.contains(space_id) {
                continue;
            }
            if let Err(error) = self
                .deliver_control(ControlRequest::SessionRevoke {
                    space_id: *space_id,
                    account_id: revoked.account_id,
                    session_id: *session_id,
                    stop_work: false,
                })
                .await
            {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), |error| Err(Self::notification_pending(error)))
    }

    fn notification_pending(error: HostingError) -> HostingError {
        tracing::warn!(
            target: "neha::hosting",
            event = "hosting.session_revocation.notification_pending",
            error = %error,
            "the Session change committed; Space notification will be retried"
        );
        HostingError::NotificationPending
    }
}

impl SessionAuthority for DeploymentRuntime {
    fn session_cookie_name(&self, space_id: &str) -> String {
        if self.cp.single_origin() {
            return self.cp.session_cookie_name();
        }
        if self.cp.public_origin().starts_with("https://") {
            format!("__Host-neha_space_{space_id}")
        } else {
            format!("neha_space_{space_id}")
        }
    }

    fn resolve_token<'a>(
        &'a self,
        space_id: &'a str,
        token: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<DelegatedIdentity>, String>> {
        Box::pin(async move {
            let Ok(space) = space_id.parse::<Id>() else {
                return Ok(None);
            };
            // Native clients keep one Host Session and send it to both planes.
            // Browsers on Space subdomains still use the one-use /__auth
            // handoff below, so their Origin and cookie isolation is unchanged.
            if let Some((account, session)) = self
                .cp
                .store
                .authenticate(&store::hash_token(token))
                .await
                .map_err(|error| error.to_string())?
            {
                let Some(space) = self
                    .cp
                    .store
                    .space(space)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(None);
                };
                if space.status != "active"
                    || space.deleted_at.is_some()
                    || self
                        .cp
                        .store
                        .space_membership(space.id, account.id)
                        .await
                        .map_err(|error| error.to_string())?
                        .is_none()
                {
                    return Ok(None);
                }
                if self.cp.proxy.deployment().is_cluster() {
                    self.ensure_cluster_identity(space.id, account.id, &account.display_name)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                return Ok(Some(DelegatedIdentity {
                    host_account_id: account.id,
                    subject: self.cp.subject(space.id, account.id),
                    display_name: account.display_name,
                    host_session_id: session.id,
                    kind: session.kind,
                    name: session.name,
                    created_at: session.created_at,
                    last_seen: session.last_seen,
                    credential_source: neha_space::identity::DelegatedCredentialSource::HostSession,
                }));
            }
            if self.cp.single_origin() {
                return Ok(None);
            }
            let Some(session) = self
                .cp
                .store
                .resolve_space_session(space, token)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if !self
                .cp
                .store
                .session_active(session.host_session_id)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(None);
            }
            let Some(space) = self
                .cp
                .store
                .space(space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if space.status != "active"
                || self
                    .cp
                    .store
                    .space_membership(space.id, session.account_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .is_none()
            {
                return Ok(None);
            }
            let Some(account) = self
                .cp
                .store
                .account(session.account_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if self.cp.proxy.deployment().is_cluster() {
                self.ensure_cluster_identity(space.id, account.id, &account.display_name)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            let host_session = self
                .cp
                .store
                .sessions_for(account.id)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|host_session| host_session.id == session.host_session_id)
                .ok_or_else(|| "the host Session is no longer live".to_owned())?;

            Ok(Some(DelegatedIdentity {
                host_account_id: account.id,
                subject: self.cp.subject(space.id, account.id),
                display_name: account.display_name,
                host_session_id: host_session.id,
                kind: host_session.kind,
                name: host_session.name,
                created_at: host_session.created_at,
                last_seen: host_session.last_seen,
                credential_source: neha_space::identity::DelegatedCredentialSource::SpaceSession,
            }))
        })
    }

    fn exchange_handoff<'a>(
        &'a self,
        space_id: &'a str,
        code: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<DelegatedSignIn>, String>> {
        Box::pin(async move {
            let Ok(space) = space_id.parse::<Id>() else {
                return Ok(None);
            };
            let hash = store::hash_token(code);
            let Some(handoff) = self
                .cp
                .store
                .consume_handoff(&hash, space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if !self
                .cp
                .store
                .session_active(handoff.host_session_id)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(None);
            }
            let Some(space) = self
                .cp
                .store
                .space(space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if space.status != "active"
                || self
                    .cp
                    .store
                    .space_membership(space.id, handoff.account_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .is_none()
            {
                return Ok(None);
            }
            let Some(account) = self
                .cp
                .store
                .account(handoff.account_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if self.cp.proxy.deployment().is_cluster() {
                self.ensure_cluster_identity(space.id, account.id, &account.display_name)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            let token = self
                .cp
                .store
                .issue_space_session_from_handoff(
                    space.id,
                    account.id,
                    handoff.host_session_id,
                    &hash,
                )
                .await
                .map_err(|error| error.to_string())?;
            let session = self
                .cp
                .store
                .sessions_for(account.id)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|session| session.id == handoff.host_session_id)
                .ok_or_else(|| "the host Session is no longer live".to_owned())?;

            Ok(Some(DelegatedSignIn {
                token,
                identity: DelegatedIdentity {
                    host_account_id: account.id,
                    subject: self.cp.subject(space.id, account.id),
                    display_name: account.display_name.clone(),
                    host_session_id: session.id,
                    kind: session.kind,
                    name: session.name,
                    created_at: session.created_at,
                    last_seen: session.last_seen,
                    credential_source:
                        neha_space::identity::DelegatedCredentialSource::SpaceSession,
                },
            }))
        })
    }

    fn live_sessions<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(Vec::new());
            };
            let Some(account_id) = self
                .cp
                .resolve_active_member_account(space_id, subject)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(Vec::new());
            };
            if !self.cp.single_origin() {
                return self
                    .cp
                    .store
                    .live_space_sessions_for_account(space_id, account_id)
                    .await
                    .map_err(|error| error.to_string());
            }
            let sessions = self
                .cp
                .store
                .sessions_for(account_id)
                .await
                .map_err(|error| error.to_string())?;
            Ok(sessions.into_iter().map(|session| session.id).collect())
        })
    }

    fn all_live_sessions<'a>(
        &'a self,
        space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(Vec::new());
            };
            if !self.cp.single_origin() {
                return Ok(self
                    .cp
                    .store
                    .live_space_sessions(space_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .map(|(_, session)| session)
                    .collect());
            }
            let mut sessions = Vec::new();
            for account in self
                .cp
                .store
                .space_member_accounts(space_id)
                .await
                .map_err(|error| error.to_string())?
            {
                sessions.extend(
                    self.cp
                        .store
                        .sessions_for(account)
                        .await
                        .map_err(|error| error.to_string())?
                        .into_iter()
                        .map(|session| session.id),
                );
            }
            Ok(sessions)
        })
    }

    fn space_session_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
        host_session_id: Id,
        source: neha_space::identity::DelegatedCredentialSource,
    ) -> neha_space::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(false);
            };
            let account = match source {
                neha_space::identity::DelegatedCredentialSource::HostSession => self
                    .cp
                    .store
                    .host_session_account(space_id, host_session_id)
                    .await
                    .map_err(|error| error.to_string())?,
                neha_space::identity::DelegatedCredentialSource::SpaceSession => self
                    .cp
                    .store
                    .space_session_account(space_id, host_session_id)
                    .await
                    .map_err(|error| error.to_string())?,
            };
            Ok(account.is_some_and(|account| self.cp.subject(space_id, account) == subject))
        })
    }

    fn member_active<'a>(
        &'a self,
        space_id: &'a str,
        subject: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(false);
            };
            if let Some(active) = self
                .cp
                .store
                .member_active_by_subject(space_id, subject)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(active);
            }
            // Always retry the indexed lookup after backfill even if this call
            // updated 0 rows: another concurrent task or Pod may have won the
            // backfill race between our miss and our `UPDATE ... WHERE subject IS NULL`.
            let _ = self
                .cp
                .ensure_space_member_subjects(space_id)
                .await
                .map_err(|error| error.to_string())?;
            Ok(self
                .cp
                .store
                .member_active_by_subject(space_id, subject)
                .await
                .map_err(|error| error.to_string())?
                .unwrap_or(false))
        })
    }

    fn touch_session<'a>(
        &'a self,
        session: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.cp
                .store
                .touch_session(session)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn root_origin<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move { Ok(Some(self.cp.public_origin())) })
    }

    fn space_name<'a>(
        &'a self,
        space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            let Ok(space_id) = space_id.parse::<Id>() else {
                return Ok(None);
            };
            let Some(space) = self
                .cp
                .store
                .space(space_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            Ok(Some(space.name))
        })
    }

    fn revoke_session<'a>(
        &'a self,
        session: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            match ControlPlane::revoke_session(&self.cp, session).await {
                Ok(()) | Err(HostingError::NotificationPending) => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        })
    }

    fn revoke_space_session<'a>(
        &'a self,
        space_id: &'a str,
        host_session_id: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let space_id = space_id
                .parse::<Id>()
                .map_err(|_| "invalid Space id".to_owned())?;
            self.cp
                .store
                .revoke_space_session(space_id, host_session_id)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn revoke_all<'a>(
        &'a self,
        subject: &'a str,
        caller: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
        Box::pin(async move {
            // Look up the Account via the indexed `space_members.subject`
            // column, lazily backfilling pre-upgrade Spaces only on a miss.
            // The host transaction checks the caller and returns the rows it
            // removed, so a session that appeared after the read is never left
            // out of the broadcast.
            let mut account = self
                .cp
                .store
                .spaces_by_subject(subject)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|(space_id, account_id)| self.cp.subject(*space_id, *account_id) == subject)
                .map(|(_, account_id)| account_id);
            if account.is_none() {
                let unbackfilled = self
                    .cp
                    .store
                    .spaces_with_unbackfilled_subjects()
                    .await
                    .map_err(|error| error.to_string())?;
                for space_id in unbackfilled {
                    let _ = self
                        .cp
                        .ensure_space_member_subjects(space_id)
                        .await
                        .map_err(|error| error.to_string())?;
                }
                // Unconditionally retry the indexed lookup once after checking
                // for unbackfilled rows so a concurrent backfill on another
                // task or Pod between our initial miss and the backfill step
                // cannot cause a false miss.
                account = self
                    .cp
                    .store
                    .spaces_by_subject(subject)
                    .await
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|(space_id, account_id)| {
                        self.cp.subject(*space_id, *account_id) == subject
                    })
                    .map(|(_, account_id)| account_id);
            }
            let Some(account) = account else {
                return Ok(None);
            };
            let space_ids = self
                .cp
                .account_space_ids(account)
                .await
                .map_err(|error| error.to_string())?;
            let revoked = self
                .cp
                .store
                .revoke_all_for_caller(account, caller)
                .await
                .map_err(|error| error.to_string())?;
            if let Some(revoked) = &revoked
                && let Err(error) = self
                    .notify_revoked_sessions(&space_ids, revoked, true)
                    .await
                && !matches!(error, HostingError::NotificationPending)
            {
                return Err(error.to_string());
            }
            Ok(revoked.map(|revoked| revoked.sessions))
        })
    }
}

impl DeploymentRuntime {
    /// Installs this running Deployment behind the Control Plane's seam.
    pub(super) fn install_space_control(self: &Arc<Self>) {
        let control: Arc<dyn SpaceControl> = Arc::new(RuntimeSeam(Arc::downgrade(self)));
        self.cp.install_space_control(control);
    }
}

/// The running Deployment behind the Control Plane's seam.
///
/// The adapter holds only a weak reference to the runtime, so the Control
/// Plane's installed handle never forms a cycle with the runtime that owns it.
struct RuntimeSeam(std::sync::Weak<DeploymentRuntime>);

impl RuntimeSeam {
    fn upgrade(&self) -> Result<Arc<DeploymentRuntime>, HostingError> {
        self.0.upgrade().ok_or_else(|| {
            HostingError::Unavailable("the deployment runtime is not available".to_owned())
        })
    }
}

impl SpaceControl for RuntimeSeam {
    fn sync_space_id(&self, space_id: Id) -> seam::BoxFuture<'_, Result<(), HostingError>> {
        Box::pin(async move { self.upgrade()?.sync_space_id(space_id).await })
    }

    fn ensure_default_space<'a>(
        &'a self,
        account: &'a HostAccount,
    ) -> seam::BoxFuture<'a, Result<HostSpace, HostingError>> {
        Box::pin(async move { self.upgrade()?.ensure_default_space(account).await })
    }

    fn complete_open_onboarding<'a>(
        &'a self,
        account: &'a HostAccount,
        session: &'a HostSession,
    ) -> seam::BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            match self.0.upgrade() {
                Some(runtime) => runtime.complete_open_onboarding(account, session).await,
                None => None,
            }
        })
    }

    fn enter_space_named<'a>(
        &'a self,
        account: &'a HostAccount,
        session: &'a HostSession,
        space_id: Id,
        display_name: Option<&'a str>,
    ) -> seam::BoxFuture<'a, Result<String, HostingError>> {
        Box::pin(async move {
            self.upgrade()?
                .enter_space_named(account, session, space_id, display_name)
                .await
        })
    }

    fn ensure_space_open<'a>(
        &'a self,
        address: &'a str,
    ) -> seam::BoxFuture<'a, Result<(), HostingError>> {
        Box::pin(async move {
            self.upgrade()?
                .space(address)
                .await
                .map(|_| ())
                .map_err(|status| {
                    if status == StatusCode::NOT_FOUND {
                        HostingError::NotFound("no such Space")
                    } else {
                        HostingError::Unavailable("the Space could not be opened".to_owned())
                    }
                })
        })
    }

    fn notify_account_frozen(&self, account: Id) -> seam::BoxFuture<'_, Result<(), HostingError>> {
        Box::pin(async move { self.upgrade()?.notify_account_frozen(account).await })
    }

    fn notify_revoked_sessions<'a>(
        &'a self,
        space_ids: &'a [Id],
        revoked: &'a SessionRevocation,
        stop_work: bool,
    ) -> seam::BoxFuture<'a, Result<(), HostingError>> {
        Box::pin(async move {
            self.upgrade()?
                .notify_revoked_sessions(space_ids, revoked, stop_work)
                .await
        })
    }

    fn record_invitation_changed<'a>(
        &'a self,
        space_id: Id,
        caller: Id,
        command: &'a str,
    ) -> seam::BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(runtime) = self.0.upgrade() {
                runtime
                    .record_invitation_changed(space_id, caller, command)
                    .await;
            }
        })
    }

    fn directory_sync_lock(
        &self,
        space_id: Id,
    ) -> seam::BoxFuture<'_, Arc<tokio::sync::Mutex<()>>> {
        Box::pin(async move {
            match self.0.upgrade() {
                Some(runtime) => runtime.directory_sync_lock(space_id).await,
                None => Arc::new(tokio::sync::Mutex::new(())),
            }
        })
    }

    fn clear_directory_sync_pending(&self, space_id: Id) {
        if let Some(runtime) = self.0.upgrade() {
            runtime.clear_directory_sync_pending(space_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DrainPolicy;
    use super::*;
    use neha_space::config::Storage;
    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    use neha_space::{AppendRequest, StoreError};
    use std::time::Duration;

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn cluster_worker_cleanup_requires_an_explicit_disabled_mode() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.role = Role::Space;
        });
        crate::hosting::with_control_plane_mut(&mut hosting, |cp| {
            cp.proxy =
                neha_space::proxy::ProxyConfig::cluster_for_test("secret", "127.0.0.1/32").unwrap();
        });
        let space = Id::new();
        assert!(hosting.stop_space_workers_at(space, true, 7).await.is_err());
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.workers_disabled = true;
        });
        assert!(hosting.stop_space_workers_at(space, true, 7).await.is_ok());
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.role = Role::Host;
        });
        assert!(hosting.stop_space_workers_at(space, true, 7).await.is_err());
        assert_eq!(
            hosting.open_runtime("missing").await.err(),
            Some(StatusCode::MISDIRECTED_REQUEST)
        );
        assert!(hosting.purge_expired_spaces().await.is_err());
    }

    #[tokio::test]
    async fn the_control_plane_seam_reaches_the_running_runtime() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let control = hosting
            .cp
            .space_control()
            .expect("an installed runtime seam");
        // The Control Plane asked the live runtime, not a copy: the unknown
        // Space is the runtime's own NotFound answer.
        assert!(matches!(
            control.sync_space_id(Id::new()).await,
            Err(HostingError::NotFound(_))
        ));
    }

    #[test]
    fn a_hosted_drain_waits_one_model_attempt_and_only_a_handoff_has_a_successor() {
        let handoff = DrainPolicy::graceful(true)
            .drain()
            .expect("a waiting drain");
        assert_eq!(handoff.budget, neha_space::model::MODEL_ATTEMPT_TIMEOUT);
        assert!(handoff.handoff);
        let restart = DrainPolicy::graceful(false)
            .drain()
            .expect("a waiting drain");
        assert_eq!(restart.budget, neha_space::model::MODEL_ATTEMPT_TIMEOUT);
        assert!(!restart.handoff);
        assert!(DrainPolicy::immediate().drain().is_none());
    }

    /// Builds a Local test Deployment with one active Space row.
    async fn deployment_with_space(address: &str) -> (tempfile::TempDir, Arc<Hosting>, HostSpace) {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store
            .create_account("owner@example.com", "Owner", "unused", true, 1)
            .await
            .unwrap();
        let space = hosting
            .cp
            .store
            .insert_space(Id::new(), address, "Test Space", owner.id)
            .await
            .unwrap();
        hosting.cp.store.activate_space(space.id).await.unwrap();
        (directory, hosting, space)
    }

    #[tokio::test]
    async fn a_draining_pod_serves_its_held_spaces_and_answers_a_released_one_with_bare_421() {
        let (directory, hosting, space) = deployment_with_space("held").await;
        let runtime = hosting.open_runtime("held").await.expect("the Space opens");
        // The Pod stops accepting new work, but a Space it already serves keeps
        // serving, so in-flight commands and Bot callbacks never see the drain.
        hosting.cp.begin_shutdown();
        let served = hosting
            .open_runtime("held")
            .await
            .expect("a held Space keeps serving while draining");
        assert!(Arc::ptr_eq(&served.server, &runtime.server));
        // A released Space is moved, not failing: a bare 421 while no Owner is
        // known, never the 503 that would report a local fault.
        hosting.stop_space_runtime(space.id).await;
        assert_eq!(
            hosting.open_runtime("held").await.err(),
            Some(StatusCode::MISDIRECTED_REQUEST)
        );
        // An address that never existed stays 404.
        assert_eq!(
            hosting.open_runtime("missing").await.err(),
            Some(StatusCode::NOT_FOUND)
        );
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_drain_that_begins_during_an_open_aborts_the_late_runtime() {
        let (directory, hosting, space) = deployment_with_space("racing").await;
        let (reached, release) = crate::hosting::test_support::pause_open_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("racing").await })
        };
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the open reaches its pause");
        // The drain begins while the open is still running: its result must be
        // aborted instead of inserted after the Pod stopped taking Spaces.
        hosting.cp.begin_shutdown();
        release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("the open finishes")
            .expect("the open task");
        assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        assert!(
            open_steps_for_test(space.id).is_empty(),
            "recovery and the Run pump wake must not start on an aborted open"
        );
        // The next request takes the same bare 421 path.
        assert_eq!(
            hosting.open_runtime("racing").await.err(),
            Some(StatusCode::MISDIRECTED_REQUEST)
        );
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn an_open_admitted_before_shutdown_stops_at_the_opening_lock() {
        let (directory, hosting, space) = deployment_with_space("admission-race").await;
        let (reached, release) = pause_opening_admission_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("admission-race").await })
        };
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the request passes admission");
        // Readiness flips while the request is descheduled before it registers
        // in `opening`: the opening-lock check must refuse it, so shutdown
        // cannot see both maps empty and break with this open still pending.
        hosting.cp.begin_shutdown();
        release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("the request finishes")
            .expect("the request task");
        assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(hosting.opening.lock().await.is_empty());
        assert!(hosting.spaces.lock().await.is_empty());
        assert!(open_steps_for_test(space.id).is_empty());
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_drain_that_begins_before_recovery_aborts_the_open_without_starting_work() {
        let (directory, hosting, space) = deployment_with_space("late-race").await;
        let (reached, release) = pause_before_recovery_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("late-race").await })
        };
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the open reaches its last pause");
        // The drain begins after the lease is acquired but before recovery and
        // the Run pump wake: no Model attempt may start on the aborted runtime.
        hosting.cp.begin_shutdown();
        release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("the open finishes")
            .expect("the open task");
        assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        assert!(
            open_steps_for_test(space.id).is_empty(),
            "recovery and the Run pump wake must not start after the drain"
        );
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_shutdown_during_platform_startup_refuses_the_open_before_the_wake() {
        let (directory, hosting, space) = deployment_with_space("publish-race").await;
        let (reached, release) = pause_before_publish_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("publish-race").await })
        };
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the open reaches the publish boundary");
        // The shutdown begins after the platform startup awaits but before the
        // runtime is published: the queue wake must not start any Run.
        hosting.cp.begin_shutdown();
        release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("the open finishes")
            .expect("the open task");
        assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        assert!(hosting.opening.lock().await.is_empty());
        let steps = open_steps_for_test(space.id);
        assert!(
            steps.contains(&"recovery"),
            "the platform startup ran before the boundary: {steps:?}"
        );
        assert!(
            !steps.contains(&"wake"),
            "the Run pump wake must not start after the shutdown: {steps:?}"
        );
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_stop_during_the_expiry_startup_scan_enqueues_nothing() {
        let (directory, hosting, space) = deployment_with_space("expiry-gate").await;
        neha_space::test_support::expiry::force_startup_expiry_for_test(space.id, Id::new());
        let (reached, release) =
            neha_space::test_support::expiry::pause_startup_enqueue_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("expiry-gate").await })
        };
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the expiry startup scan reaches its enqueue gate");
        // The shutdown begins after the scan started but before it enqueues:
        // the durable expiry event stays, but no Run pump may start here.
        hosting.cp.begin_shutdown();
        release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("the open finishes")
            .expect("the open task");
        assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(
            neha_space::test_support::expiry::startup_enqueues_for_test(space.id).is_empty(),
            "a stopping open enqueues no Bot"
        );
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        assert!(hosting.opening.lock().await.is_empty());
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_stop_during_the_automation_startup_scan_wakes_nothing() {
        let (directory, hosting, space) = deployment_with_space("automation-gate").await;
        neha_space::test_support::automation::force_startup_wake_for_test(space.id, Id::new());
        let (reached, release) =
            neha_space::test_support::automation::pause_startup_wake_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("automation-gate").await })
        };
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the automation startup scan reaches its wake gate");
        // The shutdown begins before the queued Standing Work is woken: no Run
        // pump may start on the unpublished runtime.
        hosting.cp.begin_shutdown();
        release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("the open finishes")
            .expect("the open task");
        assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(
            neha_space::test_support::automation::startup_wakes_for_test(space.id).is_empty(),
            "a stopping open wakes no Standing Work"
        );
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        assert!(hosting.opening.lock().await.is_empty());
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_stop_interleaved_with_the_expiry_watcher_enqueues_nothing() {
        let (directory, hosting, space) = deployment_with_space("expiry-watcher-gate").await;
        neha_space::test_support::expiry::force_watcher_enqueue_for_test(space.id, Id::new());
        let (watcher_reached, watcher_release) =
            neha_space::test_support::expiry::pause_watcher_enqueue_for_test(space.id);
        let (publish_reached, publish_release) = pause_before_publish_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("expiry-watcher-gate").await })
        };
        // The watcher spawned by the open is already running while the rest of
        // the startup awaits; it stops at its own enqueue gate.
        tokio::time::timeout(Duration::from_secs(5), watcher_reached.notified())
            .await
            .expect("the running expiry watcher reaches its enqueue gate");
        hosting.cp.begin_shutdown();
        watcher_release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), publish_reached.notified())
            .await
            .expect("the open reaches its publish boundary");
        publish_release.notify_one();
        let result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("the open finishes")
            .expect("the open task");
        assert_eq!(result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(
            neha_space::test_support::expiry::watcher_enqueues_for_test(space.id).is_empty(),
            "a stopping open's watcher enqueues no Bot"
        );
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        assert!(hosting.opening.lock().await.is_empty());
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_stop_refuses_a_late_default_space_activation() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner = hosting
            .cp
            .store
            .create_account("owner@example.com", "Owner", "unused", true, 1)
            .await
            .unwrap();
        let space = hosting
            .cp
            .store
            .reserve_space(Id::new(), "default", "Default", owner.id, 1, None)
            .await
            .unwrap();
        assert_eq!(space.status, "creating");
        hosting.cp.begin_shutdown();
        assert!(hosting.ensure_default_space(&owner).await.is_err());
        assert!(hosting.spaces.lock().await.is_empty());
        assert!(hosting.opening.lock().await.is_empty());
        assert!(open_steps_for_test(space.id).is_empty());
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_restart_drain_parks_workers_and_a_handoff_does_not() {
        let (directory, hosting, standby) = deployment_with_space("restart-drain").await;
        hosting
            .open_runtime("restart-drain")
            .await
            .expect("the Standalone Space opens");
        hosting
            .unload_runtime(
                standby.id,
                true,
                false,
                Some(SpaceDrain::restart(Duration::from_millis(50))),
            )
            .await
            .expect("the Standalone stop");
        assert_eq!(
            drain_steps_for_test(standby.id),
            [
                "manager_stopped",
                "parked_workers",
                "checkpoint",
                "removed",
                "closed",
            ]
        );

        // A Cluster handoff has a successor Owner, so its Hosted Workers must
        // keep running for the Pod that claims the Space.
        let handoff = hosting
            .cp
            .store
            .insert_space(
                Id::new(),
                "handoff-drain",
                "Handoff",
                standby.owner_account_id,
            )
            .await
            .expect("a second Space row");
        hosting
            .cp
            .store
            .activate_space(handoff.id)
            .await
            .expect("an active second Space");
        hosting
            .open_runtime("handoff-drain")
            .await
            .expect("the Cluster Space opens");
        hosting
            .unload_runtime(
                handoff.id,
                true,
                false,
                Some(SpaceDrain::handoff(Duration::from_millis(50))),
            )
            .await
            .expect("the Cluster handoff");
        assert_eq!(
            drain_steps_for_test(handoff.id),
            ["checkpoint", "removed", "closed"]
        );
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_handoff_checkpoints_removes_closes_and_wakes_in_that_order() {
        use axum::routing::post;

        let (directory, mut hosting, space) = deployment_with_space("handoff").await;
        // Point the handoff wake at a fake Gateway that records the request.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_addr = listener.local_addr().unwrap();
        let woke = Arc::new(tokio::sync::Notify::new());
        let route_woke = Arc::clone(&woke);
        let gateway = tokio::spawn(async move {
            let app = Router::new().route(
                "/internal/spaces/{id}/wake",
                post(move || {
                    let woke = Arc::clone(&route_woke);
                    async move {
                        woke.notify_one();
                        StatusCode::NO_CONTENT
                    }
                }),
            );
            let _ = axum::serve(listener, app).await;
        });
        hosting
            .gateway_url
            .set(format!("http://{gateway_addr}"))
            .unwrap();
        crate::hosting::with_control_plane_mut(&mut hosting, |cp| {
            cp.proxy = neha_space::proxy::ProxyConfig::local_with_gateway_for_test("secret");
        });
        let runtime = hosting
            .open_runtime("handoff")
            .await
            .expect("the Space opens");
        // One unfinished Run is what makes the checkpoint write a due-now
        // wakeup and the handoff post the wake after the close.
        {
            let mut state = runtime.server.state.write().expect("the Space state");
            let run = neha_space::state::RunView {
                result: None,
                delivered: false,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                id: Id::new(),
                chat: Id::new(),
                bot: Id::new(),
                acting: Id::new(),
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                message: Id::new(),
                thread_id: None,
                seq: Seq::from_i64(1).unwrap(),
                started: Some(Seq::from_i64(2).unwrap()),
                started_at: Some(neha::time::Timestamp::UNIX_EPOCH),
                finished_at: None,
                status: neha_space::state::RunStatus::Running,
                reply: None,
                usage: None,
                usage_seq: Seq::ZERO,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                once_read_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                allow_silent: false,
            };
            state.runs.insert(run.id, run);
        }
        hosting
            .unload_runtime(
                space.id,
                true,
                false,
                Some(SpaceDrain::handoff(Duration::from_millis(50))),
            )
            .await
            .expect("the handoff unload");
        #[cfg(feature = "postgres")]
        assert!(
            tokio::time::timeout(Duration::from_secs(2), woke.notified())
                .await
                .is_ok(),
            "the handoff wakes the Space through the Gateway"
        );
        #[cfg(not(feature = "postgres"))]
        let _ = &woke;
        assert_eq!(
            drain_steps_for_test(space.id),
            ["checkpoint", "removed", "closed", "wake"]
        );
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        // A WS handler decides 1012 from exactly these two facts.
        assert!(neha_space::server::test_support::pod_draining_for_test(
            &runtime.server
        ));
        assert!(neha_space::server::test_support::is_closed_for_test(
            &runtime.server
        ));
        gateway.abort();
        drop(directory);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[tokio::test]
    async fn a_failed_drain_checkpoint_still_closes_and_wakes_the_next_owner() {
        use axum::routing::post;

        let (directory, mut hosting, space) = deployment_with_space("failed-checkpoint").await;
        // Point the handoff wake at a fake Gateway that records the request.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_addr = listener.local_addr().unwrap();
        let woke = Arc::new(tokio::sync::Notify::new());
        let route_woke = Arc::clone(&woke);
        let gateway = tokio::spawn(async move {
            let app = Router::new().route(
                "/internal/spaces/{id}/wake",
                post(move || {
                    let woke = Arc::clone(&route_woke);
                    async move {
                        woke.notify_one();
                        StatusCode::NO_CONTENT
                    }
                }),
            );
            let _ = axum::serve(listener, app).await;
        });
        hosting
            .gateway_url
            .set(format!("http://{gateway_addr}"))
            .unwrap();
        crate::hosting::with_control_plane_mut(&mut hosting, |cp| {
            cp.proxy = neha_space::proxy::ProxyConfig::local_with_gateway_for_test("secret");
        });
        let runtime = hosting
            .open_runtime("failed-checkpoint")
            .await
            .expect("the Space opens");
        // The checkpoint fails, so the unload must settle the handoff instead
        // of pretending the Space is safely handed off.
        neha_space::server::test_support::fail_next_checkpoint_for_test(&runtime.server);
        let result = hosting
            .unload_runtime(
                space.id,
                true,
                false,
                Some(SpaceDrain::handoff(Duration::from_millis(50))),
            )
            .await;
        assert!(
            result.is_err(),
            "a failed checkpoint stays visible to the shutdown"
        );
        #[cfg(feature = "postgres")]
        assert!(
            tokio::time::timeout(Duration::from_secs(2), woke.notified())
                .await
                .is_ok(),
            "a failed checkpoint still wakes the next owner"
        );
        #[cfg(not(feature = "postgres"))]
        let _ = &woke;
        assert_eq!(
            drain_steps_for_test(space.id),
            ["checkpoint", "removed", "closed", "wake"],
            "the failure path still removes, closes, and wakes"
        );
        assert!(!hosting.spaces.lock().await.contains_key(&space.id));
        assert!(neha_space::server::test_support::is_closed_for_test(
            &runtime.server
        ));
        gateway.abort();
        drop(directory);
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn a_standalone_restart_drain_never_fires_a_gateway_wake_even_with_gateway_url_set() {
        use axum::routing::post;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (directory, mut hosting, space) = deployment_with_space("standalone-no-wake").await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_addr = listener.local_addr().unwrap();
        let wakes = Arc::new(AtomicUsize::new(0));
        let route_wakes = Arc::clone(&wakes);
        let gateway = tokio::spawn(async move {
            let app = Router::new().route(
                "/internal/spaces/{id}/wake",
                post(move || {
                    let wakes = Arc::clone(&route_wakes);
                    async move {
                        wakes.fetch_add(1, Ordering::SeqCst);
                        StatusCode::NO_CONTENT
                    }
                }),
            );
            let _ = axum::serve(listener, app).await;
        });
        hosting
            .gateway_url
            .set(format!("http://{gateway_addr}"))
            .unwrap();
        crate::hosting::with_control_plane_mut(&mut hosting, |cp| {
            cp.proxy = neha_space::proxy::ProxyConfig::local_with_gateway_for_test("secret");
        });
        let runtime = hosting
            .open_runtime("standalone-no-wake")
            .await
            .expect("the Space opens");
        {
            let mut state = runtime.server.state.write().expect("the Space state");
            let run = neha_space::state::RunView {
                result: None,
                delivered: false,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                id: Id::new(),
                chat: Id::new(),
                bot: Id::new(),
                acting: Id::new(),
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                message: Id::new(),
                thread_id: None,
                seq: Seq::from_i64(1).unwrap(),
                started: Some(Seq::from_i64(2).unwrap()),
                started_at: Some(neha::time::Timestamp::UNIX_EPOCH),
                finished_at: None,
                status: neha_space::state::RunStatus::Running,
                reply: None,
                usage: None,
                usage_seq: Seq::ZERO,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                once_read_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                allow_silent: false,
            };
            state.runs.insert(run.id, run);
        }
        let wake = hosting
            .drain_space(
                space.id,
                Some(SpaceDrain::restart(Duration::from_millis(50))),
            )
            .await;
        assert!(
            wake.is_none(),
            "a Standalone restart drain must never spawn a Gateway handoff wake"
        );
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(
            !drain_steps_for_test(space.id).contains(&"wake"),
            "no wake step is recorded for a Standalone restart drain"
        );
        gateway.abort();
        drop(directory);
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn concurrent_open_runtime_and_unload_runtime_during_drain_never_double_teardown() {
        let (directory, hosting, space) = deployment_with_space("concurrent-teardown").await;
        let (reached, release) = pause_before_publish_for_test(space.id);
        let opener = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move { hosting.open_runtime("concurrent-teardown").await })
        };
        tokio::time::timeout(Duration::from_secs(5), reached.notified())
            .await
            .expect("the open reaches its publish boundary");
        // Release the open without starting shutdown yet, then immediately
        // start shutdown and unload concurrently with `open_runtime`'s
        // post-init publish checks.
        hosting.cp.begin_shutdown();
        let unloader = {
            let hosting = Arc::clone(&hosting);
            tokio::spawn(async move {
                hosting
                    .drain_space(
                        space.id,
                        Some(SpaceDrain::handoff(Duration::from_millis(50))),
                    )
                    .await
            })
        };
        release.notify_one();
        let open_result = tokio::time::timeout(Duration::from_secs(5), opener)
            .await
            .expect("open_runtime finishes")
            .expect("open_runtime task");
        let _ = tokio::time::timeout(Duration::from_secs(5), unloader)
            .await
            .expect("drain_space finishes")
            .expect("drain_space task");
        assert_eq!(open_result.err(), Some(StatusCode::MISDIRECTED_REQUEST));
        assert!(hosting.spaces.lock().await.is_empty());
        assert!(hosting.opening.lock().await.is_empty());
        drop(directory);
    }

    #[cfg(all(feature = "postgres", feature = "test-support"))]
    #[tokio::test]
    async fn a_fenced_pod_returns_503_over_421_and_skips_drain_checkpoint() {
        let Some(url) = neha_space::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL fenced-drain test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let (directory, mut hosting, space) = deployment_with_space("fenced-drain").await;
        let (pool, _schema) = neha_space::postgres::test_pool(&url).await.unwrap();
        let control = neha_space::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let node =
            neha_space::postgres::cluster::ClusterNode::start(control, "127.0.0.1:7337".to_owned())
                .await
                .unwrap();
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.cluster_node = Some(Arc::clone(&node));
        });
        let runtime = hosting
            .open_runtime("fenced-drain")
            .await
            .expect("the Space opens");
        // Fence the Pod AND begin shutdown together: fencing must outrank
        // draining everywhere (503 on open_runtime, and unload_runtime skips
        // checkpoint_for_drain / settle_handoff / wake).
        hosting.cp.begin_shutdown();
        node.expire_watchdog_for_test();
        let wake = hosting
            .drain_space(
                space.id,
                Some(SpaceDrain::handoff(Duration::from_millis(50))),
            )
            .await;
        assert!(wake.is_none(), "a fenced Pod never fires a handoff wake");
        assert!(
            drain_steps_for_test(space.id).is_empty(),
            "a fenced Pod bypasses the drain checkpoint/handoff steps"
        );
        assert!(runtime.is_closed());
        assert_eq!(
            hosting.open_runtime("fenced-drain").await.err(),
            Some(StatusCode::SERVICE_UNAVAILABLE),
            "fencing outranks draining and returns 503 instead of 421"
        );
        drop(directory);
    }

    #[tokio::test]
    async fn readiness_answers_503_while_draining_and_liveness_stays_ok() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt as _;

        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let app = super::super::routes::router(Arc::clone(&hosting.cp));
        let ready = |app: Router| async move {
            app.oneshot(Request::get("/readyz").body(Body::empty()).unwrap())
                .await
                .unwrap()
        };
        assert_eq!(ready(app.clone()).await.status(), StatusCode::OK);
        hosting.cp.begin_shutdown();
        assert_eq!(
            ready(app.clone()).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let health = app
            .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn drain_and_passivation_release_the_lease_and_remove_the_runtime() {
        let Some(url) = neha_space::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL drain test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        for passivate in [false, true] {
            let space = Id::new();
            let control = neha_space::postgres::control_pool_from(&pool)
                .await
                .unwrap();
            let server = Arc::new(
                neha_space::server::test_support::open_postgres(
                    Home::open(directory.path().join(space.to_string())).unwrap(),
                    (*pool).clone(),
                    control,
                    space,
                )
                .await
                .unwrap(),
            );
            crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
                runtime.cluster_node =
                    Some(neha_space::server::test_support::cluster_node_for_test(&server).unwrap());
            });
            hosting
                .spaces
                .lock()
                .await
                .insert(space, Arc::new(SpaceRuntime::from_server_for_test(server)));
            if passivate {
                hosting
                    .unload_runtime(space, true, true, None)
                    .await
                    .unwrap();
            } else {
                hosting
                    .drain_space(space, Some(SpaceDrain::handoff(Duration::from_millis(50))))
                    .await;
            }
            assert!(!hosting.spaces.lock().await.contains_key(&space));
            let lease = neha_space::postgres::cluster::lease_for_test(&pool, space)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(lease.0, None);
            assert!(lease.2);
        }
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn fencing_clears_an_in_flight_opening_without_waiting_for_it() {
        let Some(url) = neha_space::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL opening-fence test: NEHA_TEST_DATABASE_URL is not set");
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control = neha_space::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        let node =
            neha_space::postgres::cluster::ClusterNode::start(control, "127.0.0.1:7337".to_owned())
                .await
                .unwrap();
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.cluster_node = Some(Arc::clone(&node));
        });

        let space = Id::new();
        let cell = Arc::new(tokio::sync::OnceCell::new());
        let started = Arc::new(tokio::sync::Notify::new());
        let waiting = started.notified();
        let opening = tokio::spawn({
            let cell = Arc::clone(&cell);
            let started = Arc::clone(&started);
            async move {
                let _ = cell
                    .get_or_init(|| async {
                        started.notify_one();
                        std::future::pending::<Result<Arc<SpaceRuntime>, String>>().await
                    })
                    .await;
            }
        });
        waiting.await;
        hosting.opening.lock().await.insert(space, cell);
        node.expire_watchdog_for_test();

        tokio::time::timeout(Duration::from_secs(1), hosting.cluster_round(false))
            .await
            .expect("fencing must not wait for an in-flight OnceCell")
            .unwrap();
        assert!(
            !hosting.opening.lock().await.contains_key(&space),
            "fencing forgets the in-flight opening"
        );
        opening.abort();
    }

    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    async fn open_postgres_runtime(
        root: std::path::PathBuf,
        pool: Arc<sqlx::postgres::PgPool>,
        space: Id,
    ) -> Arc<SpaceServer> {
        let control = neha_space::postgres::control_pool_from(&pool)
            .await
            .unwrap();
        Arc::new(
            neha_space::server::test_support::open_postgres(
                Home::open(root).unwrap(),
                (*pool).clone(),
                control,
                space,
            )
            .await
            .unwrap(),
        )
    }

    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    async fn postgres_hosting()
    -> Option<(tempfile::TempDir, Arc<Hosting>, Arc<sqlx::postgres::PgPool>)> {
        let Some(url) = neha_space::postgres::test_database_url() else {
            eprintln!("skipping PostgreSQL Hosting test: NEHA_TEST_DATABASE_URL is not set");
            return None;
        };
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: "http://localhost".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        Some((directory, hosting, pool))
    }

    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    fn invitation_event() -> neha::record::EventDraft {
        neha::record::EventDraft::new(
            neha::record::EventKind::InvitationChanged,
            neha::record::Author::User(Id::new()),
            serde_json::json!({}),
        )
    }

    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn fatal_projection_unloads_only_the_failed_space_and_releases_its_lease() {
        let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
            return;
        };
        let failed = Id::new();
        let healthy = Id::new();
        let failed_server =
            open_postgres_runtime(directory.path().join("failed"), Arc::clone(&pool), failed).await;
        let healthy_server =
            open_postgres_runtime(directory.path().join("healthy"), Arc::clone(&pool), healthy)
                .await;
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.cluster_node =
                neha_space::server::test_support::cluster_node_for_test(&failed_server);
        });
        let healthy_before = neha_space::postgres::cluster::lease_for_test(&pool, healthy)
            .await
            .unwrap()
            .unwrap();
        let failed_runtime = Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(
            &failed_server,
        )));
        failed_runtime.spawn_background_for_test(std::future::pending());
        hosting
            .spaces
            .lock()
            .await
            .insert(failed, Arc::clone(&failed_runtime));
        hosting.spaces.lock().await.insert(
            healthy,
            Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(
                &healthy_server,
            ))),
        );

        neha_space::server::test_support::fail_after_apply_for_test(&failed_server);
        let error = neha_space::server::test_support::append_for_test(
            &failed_server,
            AppendRequest::new(
                Id::new(),
                "fatal-projection".to_owned(),
                vec![invitation_event()],
            ),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, StoreError::FatalProjection(_)));
        assert!(neha_space::server::test_support::is_closed_for_test(
            &failed_server
        ));
        tokio::time::timeout(Duration::from_secs(1), async {
            while failed_runtime.background_tasks_running_for_test() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a fatal projection cancels the Space's tracked tasks");

        hosting.cluster_round(true).await.unwrap();

        assert!(!hosting.spaces.lock().await.contains_key(&failed));
        assert!(hosting.spaces.lock().await.contains_key(&healthy));
        let failed_lease = neha_space::postgres::cluster::lease_for_test(&pool, failed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(failed_lease.0, None);
        assert_eq!(
            neha_space::postgres::cluster::lease_for_test(&pool, healthy)
                .await
                .unwrap()
                .unwrap(),
            healthy_before
        );
        neha_space::server::test_support::append_for_test(
            &healthy_server,
            AppendRequest::new(
                Id::new(),
                "healthy-after-fatal".to_owned(),
                vec![invitation_event()],
            ),
        )
        .await
        .unwrap();
    }

    #[cfg(all(feature = "postgres", any(test, feature = "test-support")))]
    #[tokio::test(flavor = "multi_thread")]
    async fn lost_lease_unload_preserves_the_new_owners_lease_and_fencing_token() {
        let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
            return;
        };
        let space = Id::new();
        let old_server =
            open_postgres_runtime(directory.path().join("old-owner"), Arc::clone(&pool), space)
                .await;
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.cluster_node =
                neha_space::server::test_support::cluster_node_for_test(&old_server);
        });
        hosting.spaces.lock().await.insert(
            space,
            Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(&old_server))),
        );

        let bumped = neha_space::postgres::cluster::bump_fencing_token(&pool, space)
            .await
            .unwrap();
        let new_root = directory.path().join("new-owner");
        std::fs::create_dir_all(new_root.join("secrets")).unwrap();
        std::fs::copy(
            directory.path().join("old-owner/secrets/master.key"),
            new_root.join("secrets/master.key"),
        )
        .unwrap();
        let new_server = open_postgres_runtime(new_root, Arc::clone(&pool), space).await;
        let new_token = neha_space::postgres::cluster::fencing_token_for_test(&pool, space)
            .await
            .unwrap();
        assert!(new_token > bumped);
        let new_lease = neha_space::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            new_lease.0,
            neha_space::server::test_support::pod_id_for_test(&new_server)
        );

        let error = neha_space::server::test_support::append_for_test(
            &old_server,
            AppendRequest::new(
                Id::new(),
                "stale-owner".to_owned(),
                vec![invitation_event()],
            ),
        )
        .await
        .unwrap_err();
        assert!(matches!(error, StoreError::AlreadyOwned));
        assert!(!old_server.is_live_owner());
        assert!(
            !neha_space::server::test_support::cluster_node_for_test(&old_server)
                .unwrap()
                .is_fenced()
        );

        hosting.cluster_round(false).await.unwrap();

        assert!(!hosting.spaces.lock().await.contains_key(&space));
        assert_eq!(
            neha_space::postgres::cluster::lease_for_test(&pool, space)
                .await
                .unwrap()
                .unwrap(),
            new_lease
        );
        neha_space::server::test_support::append_for_test(
            &new_server,
            AppendRequest::new(
                Id::new(),
                "new-owner-after-unload".to_owned(),
                vec![invitation_event()],
            ),
        )
        .await
        .unwrap();
    }

    #[cfg(all(feature = "postgres", feature = "test-support"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn fencing_while_open_is_unpublished_still_aborts_the_runtime() {
        let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
            return;
        };
        let space = Id::new();
        let server =
            open_postgres_runtime(directory.path().join("space"), Arc::clone(&pool), space).await;
        let node = neha_space::server::test_support::cluster_node_for_test(&server)
            .expect("postgres cluster node");
        crate::hosting::with_runtime_mut(&mut hosting, |runtime| {
            runtime.cluster_node = Some(Arc::clone(&node));
        });

        let runtime = Arc::new(SpaceRuntime::from_server_for_test(Arc::clone(&server)));
        runtime.spawn_background_for_test(std::future::pending());
        let cell: OpeningCell = Arc::new(tokio::sync::OnceCell::new());
        let _ = cell.set(Ok(Arc::clone(&runtime)));
        hosting
            .opening
            .lock()
            .await
            .insert(space, Arc::clone(&cell));

        // Fencing clears `self.opening` without tearing down the in-flight cell.
        node.expire_watchdog_for_test();
        hosting.cluster_round(false).await.unwrap();
        assert!(!hosting.opening.lock().await.contains_key(&space));
        assert!(!runtime.is_closed());

        // `open_runtime`'s post-await fence branch calls `abort_unpublished_open`.
        hosting
            .abort_unpublished_open(space, &cell, &runtime, false)
            .await;
        assert!(
            runtime.is_closed(),
            "fencing must still close an unpublished runtime after cluster_round clears opening"
        );
        assert_eq!(runtime.background_tasks_running_for_test(), 0);
    }
}
