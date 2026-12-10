//! Hosting runtime lifecycle: create, rename, delete, restore, freeze, purge,
//! and the open/stop path that owns a Space's runtime.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use neha::cluster::GATEWAY_SIGNATURE_HEADER;
use neha::id::Id;
use neha::time::Timestamp;

use super::*;

/// The bounded rate at which a draining Pod releases Spaces.
#[derive(Clone, Copy, Debug)]
pub struct DrainPolicy {
    interval: Duration,
}

impl DrainPolicy {
    /// Reads the deployment's release rate; eight Spaces per second is default.
    pub fn from_env() -> Self {
        let rate = std::env::var("NEHA_DRAIN_SPACES_PER_SECOND")
            .ok()
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|rate| *rate > 0)
            .unwrap_or(8);
        Self::for_rate(rate)
    }

    /// Builds a policy from a positive Spaces-per-second rate.
    pub(crate) fn for_rate(rate: u32) -> Self {
        let rate = if rate == 0 { 8 } else { rate };
        Self {
            interval: Duration::from_nanos(1_000_000_000 / u64::from(rate)),
        }
    }

    /// Keeps the historical immediate shutdown outside Cluster deployments.
    pub fn immediate() -> Self {
        Self {
            interval: Duration::ZERO,
        }
    }

    /// Waits before releasing the next Space.
    pub async fn wait(&self) {
        if !self.interval.is_zero() {
            tokio::time::sleep(self.interval).await;
        }
    }
}

/// Cancels a Hosted Space's tracked background tasks when a projection fault
/// closes it; the unload path then joins them.
fn install_fatal_task_canceller(server: &Arc<SpaceServer>, tasks: &crate::space_tasks::SpaceTasks) {
    server.store.add_fatal_handler({
        let tasks = tasks.clone();
        Arc::new(move || tasks.abort_all())
    });
}

impl Hosting {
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
        let Some(_lease) = self.store.try_maintenance_lock().await? else {
            return Ok(false);
        };
        self.auth_state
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
        self.reject_single_origin_mutation()?;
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
        if !single_default && !self.single_origin() {
            let mut active_owned: Vec<HostSpace> = self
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
                let known = self.store.addresses().await?;
                address::suggest(name, |candidate| {
                    known.iter().any(|address| address == candidate)
                })
            }
        };
        let id = Id::new();
        let space = self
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
        #[cfg(feature = "test-support")]
        if single_default {
            self.pause_default_reservation().await;
        }
        if self.role == Role::Host && self.proxy.deployment().is_cluster() {
            self.finish_cold_space(&space, owner).await?;
            return self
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
                if let Err(error) = self.store.activate_space(id).await {
                    drop(spaces);
                    Self::abort_runtime(&runtime).await;
                    if !single_default {
                        let _ = self.store.forget_space(id).await;
                        if !existed {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                    return Err(error.into());
                }
                spaces.insert(id, runtime);
                drop(spaces);
                if !single_default
                    && self.config.multi_space
                    && (!self.verification_required() || owner.email_verified)
                    && let Err(error) = self.store.grant_initial_credit_once(owner.id, id).await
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
                    let _ = self.store.forget_space(id).await;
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
        let _provisioning = self.store.lock_space_directory(space.id).await?;
        let subject = self.subject(space.id, owner.id);
        self.space_backend
            .provision_cold(space.id, &subject, &owner.display_name)
            .await?;
        #[cfg(feature = "test-support")]
        pause_cold_provision(space.id).await;
        let directory = self.space_backend.read_directory(space.id).await?;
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
        self.store.activate_space(space.id).await?;
        if self.config.multi_space
            && (!self.verification_required() || owner.email_verified)
            && let Err(error) = self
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
            .store
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status != "deleted")
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.refresh_directory_for(&space).await?;
        let space = self
            .store
            .space(id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id != account.id {
            return Err(HostingError::Message("no such Space".to_owned()));
        }
        self.store.rename_space(id, account.id, name).await?;
        Ok(())
    }

    /// Deletes one Space its Owner owns, then stops its runtime and workers.
    pub async fn delete_space(
        self: &Arc<Self>,
        account: &HostAccount,
        id: Id,
        confirm_name: &str,
    ) -> Result<HostSpace, HostingError> {
        self.reject_single_origin_mutation()?;
        let space = self
            .store
            .space(id)
            .await?
            .filter(|space| {
                space.deleted_at.is_none() && matches!(space.status.as_str(), "active" | "disabled")
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.refresh_directory_for(&space).await?;
        let space = self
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
        let _space = self.space_change_lock(id).await?;

        let deleted = self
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
        let target = if self.proxy.deployment().is_cluster() {
            self.owner(id).await?
        } else {
            control::Owner::Local { epoch: 0 }
        };
        let epoch = self.fence_space_with_worker_cleanup(id, true).await?;
        if self.proxy.deployment().is_cluster() {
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
        self.require_fresh_operator(operator, "only an Operator can restore Spaces")
            .await?;
        self.reject_single_origin_mutation()?;
        let restoring = self.restore_lifecycle_lock(id).await;
        let _restoring = restoring.lock().await;
        let _space = self.space_change_lock(id).await?;

        let now = Timestamp::now().as_microseconds();
        let retention = i64::try_from(SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
        self.store
            .space(id)
            .await?
            .filter(|space| {
                space.status == "deleted"
                    && space
                        .deleted_at
                        .is_some_and(|at| at > now.saturating_sub(retention))
            })
            .ok_or(HostingError::NotFound("no such Space"))?;
        if !self.space_backend.directory_available(id).await? {
            return Err(HostingError::NotFound(
                "the deleted Space directory is unavailable",
            ));
        }

        self.stop_space_runtime(id).await;
        let epoch = match self.space_backend.prepare_restore(id).await {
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

    /// Releases a purged Space's address reservation for a new Space.
    pub async fn release_sealed_address(
        &self,
        operator: &HostAccount,
        address: &str,
    ) -> Result<(), HostingError> {
        self.require_fresh_operator(operator, "only an Operator can release Space addresses")
            .await?;
        self.reject_single_origin_mutation()?;
        let address = validate(address).map_err(HostingError::Message)?;
        if self.store.release_sealed_address(&address).await? {
            Ok(())
        } else {
            Err(HostingError::NotFound("no such reserved Space address"))
        }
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
        for space in self.store.spaces_by_status("deleted").await? {
            let lifecycle = self.restore_lifecycle_lock(space.id).await;
            let _lifecycle = lifecycle.lock().await;
            let Some(current) = self.store.space(space.id).await? else {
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
        let candidates = self.store.purge_deleted_spaces(before).await?;
        let mut purged = Vec::with_capacity(candidates.len());
        for (id, address) in candidates {
            if failed_workers.contains(&id) {
                continue;
            }
            let lifecycle = self.restore_lifecycle_lock(id).await;
            let _lifecycle = lifecycle.lock().await;
            let Some(current) = self.store.space(id).await? else {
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
            if let Err(error) = self.space_backend.purge(id).await {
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
            if let Err(error) = self.store.delete_space_row(id).await {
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
    async fn purge_space_blobs(&self, id: Id) -> Result<(), crate::blobs::BlobsError> {
        match &self.storage {
            Storage::Local => Ok(()),
            Storage::S3(base) => crate::blobs::purge_s3_space(base, id).await,
        }
    }

    /// Removes one cold Space directory without following a symlink outside the
    /// Spaces root. A missing directory is already in the requested state.
    async fn remove_space_directory(&self, id: Id) -> Result<(), HostingError> {
        let spaces_root = self.config.root.join("spaces");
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
        let root = tokio::fs::canonicalize(&self.config.root).await?;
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

    /// Removes a Space from the serving maps and stops its runtime.
    pub(super) async fn stop_space_runtime(&self, id: Id) {
        // Freeze and delete both stop one Space; the second waits for the
        // first, so neither can answer while the other still has an open in
        // flight.
        let stopping = {
            let mut shutdowns = self.shutdowns.lock().await;
            Arc::clone(
                shutdowns
                    .entry(id)
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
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
            // Refuse new work and wait for every accepted socket handler to
            // finish before settling: a handler that is still in `on_connected`
            // would otherwise open a session the flush can never see. The
            // meter is flushed afterwards, while the store is still open.
            // `begin_drain` is intentionally skipped here: it also marks the
            // shared Pod draining, which stopping one Space must not do.
            if let Some(meter) = runtime.server.compute_meter() {
                meter.stop_accepting();
            }
            runtime.server.close();
            runtime.server.runs.shutdown().await;
            runtime.tasks.shutdown().await;
            runtime.server.wait_for_accepted_sockets().await;
            if let Some(meter) = runtime.server.compute_meter() {
                meter.flush_all().await;
            }
            let _ = Self::park_workers(runtime).await;
            let _ = runtime.server.store.checkpoint().await;
        }
        let runtime = self.spaces.lock().await.remove(&id);
        if let Some(runtime) = runtime {
            // Same graceful settlement as the opening path: a stop or delete
            // must not drop the final slices of its live Worker sessions.
            if let Some(meter) = runtime.server.compute_meter() {
                meter.stop_accepting();
            }
            runtime.server.close();
            runtime.server.runs.shutdown().await;
            runtime.tasks.shutdown().await;
            runtime.server.wait_for_accepted_sockets().await;
            if let Some(meter) = runtime.server.compute_meter() {
                meter.flush_all().await;
            }
            let _ = Self::park_workers(&runtime).await;
            let _ = runtime.server.store.checkpoint().await;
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
        Ok(self.store.bump_space_fencing(id).await?)
    }

    /// Fences a Space and durably records the Worker cleanup it now requires.
    async fn fence_space_with_worker_cleanup(
        &self,
        id: Id,
        keep_data: bool,
    ) -> Result<u64, HostingError> {
        Ok(self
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
            let Some(pool) = &self.cluster_pool else {
                return Ok(());
            };
            let mut spaces = self.store.all_spaces().await?;
            spaces.extend(self.store.deleted_spaces().await?);
            for space in spaces {
                let Some((epoch, keep_data)) =
                    crate::postgres::cluster::pending_worker_cleanup(pool, space.id)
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
        if let Some(pool) = &self.cluster_pool {
            crate::postgres::cluster::clear_worker_cleanup(pool, id, epoch)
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
            return if self.config.worker_config.is_some() {
                Err("the Worker subsystem cannot be both enabled and disabled".to_owned())
            } else {
                self.confirm_worker_cleanup(id, epoch).await
            };
        }
        let Some(config) = &self.config.worker_config else {
            if self.proxy.deployment().is_cluster() {
                return Err("the Worker subsystem is not configured".to_owned());
            }
            return self.confirm_worker_cleanup(id, epoch).await;
        };
        let result = crate::workers::stop_space_workers(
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
        let Some(pool) = &self.cluster_pool else {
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
            .proxy
            .sign_internal(&axum::http::Method::POST, &uri, &host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        let response = self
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
        if self.proxy.deployment().is_cluster() {
            tokio::fs::create_dir_all(&space_path).await?;
            let deployment_config = self.config.root.join("config.toml");
            if deployment_config.exists() {
                tokio::fs::copy(deployment_config, space_path.join("config.toml")).await?;
            }
        }
        let home = Home::resolve(space_path)?;
        let ticket_path = if self.single_origin()
            && self.proxy.deployment() == crate::config::DeploymentMode::Local
        {
            crate::ticket::path(&home)
        } else {
            None
        };
        let storage = self.storage.for_space(space.id);
        let public_url = self.space_origin(&space.address);
        let public_host = public_authority(&public_url)
            .unwrap_or_else(|| format!("{}.{}", space.address, self.config.domain));
        let worker_config = self.config.worker_config.clone().map(|config| {
            config
                .with_space(space.id.to_string())
                .with_public_host(public_host.clone())
        });
        #[cfg(feature = "postgres")]
        let cluster_node = self.cluster_node.clone();
        #[cfg(not(feature = "postgres"))]
        let cluster_node = None;
        let delegated_models = self
            .config
            .multi_space
            .then(|| Arc::clone(self) as Arc<dyn crate::server::DelegatedModels>);
        // One Hosted Compute price for every Hosted deployment: the Control
        // Plane's configuration row, read through this seam. A Local
        // deployment is free and has no Control Plane row to read.
        let hosted_compute = (self.proxy.deployment() != crate::config::DeploymentMode::Local)
            .then(|| Arc::clone(self) as Arc<dyn crate::server::HostedComputePricing>);
        let mut options = crate::server::SpaceOptions {
            home,
            ui: self.config.ui.clone(),
            tool_timeout: neha_computer::local::DEFAULT_TIMEOUT,
            public_url: Some(public_url.clone()),
            worker_config,
            proxy: self.proxy.for_delegated_space(),
            clock: Arc::new(crate::clock::SystemClock),
            presence_clock: Box::new(crate::presence::SystemClock),
            private_roots: self.stdio_private_roots(),
            delegated: Some(crate::server::DelegatedSpaceOptions {
                authority: Arc::clone(self) as Arc<dyn SessionAuthority>,
                directory: self.directory(),
                space_id: Some(space.id.to_string()),
                policy: self.policy.clone(),
                cluster_node,
                database: None,
                space_id_override: None,
                storage: Some(storage),
                shared: Some(Arc::clone(&self.shared_transport)),
                models: delegated_models.clone(),
                hosted_compute,
            }),
        };
        #[cfg(feature = "test-support")]
        if let Some((pool, control)) = &self.cluster_test_pool {
            let pools = Arc::new(crate::postgres::PgPools {
                business: Arc::new(pool.clone()),
                control: Arc::new(control.clone()),
            });
            let delegated = options
                .delegated
                .as_mut()
                .expect("a delegated open carries its seams");
            delegated.database = Some(crate::postgres::Database::Postgres(pools));
            delegated.space_id_override = Some(space.id);
        }
        let server = SpaceServer::open_delegated(options).await?;
        let server = Arc::new(server);
        if self.proxy.deployment() == crate::config::DeploymentMode::Local {
            server.links.set_public_host(Some(public_host));
        }
        let bot_url = if self.proxy.deployment() == crate::config::DeploymentMode::Local {
            let mut url = reqwest::Url::parse(&public_url)
                .map_err(|error| HostingError::Message(format!("the Space origin: {error}")))?;
            url.set_host(Some("127.0.0.1"))
                .map_err(|_| HostingError::Message("the Space origin has no host".to_owned()))?;
            url.origin().ascii_serialization()
        } else {
            public_url.clone()
        };
        server
            .runtime
            .lock()
            .map_err(|_| {
                HostingError::Message("the Space runtime state is unavailable".to_owned())
            })?
            .url = Some(bot_url);
        let tasks = crate::space_tasks::SpaceTasks::new();
        // A fatal projection fault must cancel this Space's background tasks at
        // once; the unload path then waits for them before it releases the
        // lease and the home.
        install_fatal_task_canceller(&server, &tasks);
        if let Some(delegated) = delegated_models.clone()
            && let Ok(parsed_space_id) = server.space_id.parse::<Id>()
        {
            let store = server.store.record().clone();
            tasks.spawn(async move {
                crate::billing::reconcile_unsynced_deployment_usage(
                    &store,
                    &delegated,
                    parsed_space_id,
                )
                .await;
            });
        }
        if let Some(meter) = server.compute_meter() {
            let meter = Arc::clone(meter);
            tasks.spawn(async move {
                meter.reconcile_unsynced().await;
            });
        }
        let opened = async {
            let owner = self
                .store
                .account(space.owner_account_id)
                .await?
                .ok_or_else(|| HostingError::Message("the Space Owner is gone".to_owned()))?;
            server
                .provision_delegated_owner(&self.subject(space.id, owner.id), &owner.display_name)
                .await?;
            // The Record may be ahead of the host cache after an ownership
            // transfer committed while this Space was closed.
            self.repair_local_identity_roles(&server).await?;
            self.sync_directory(space, &server).await?;
            if ticket_path.is_some() {
                server
                    .issue_local_ticket(ticket_path.clone(), &public_url)
                    .await?;
            }
            self.refresh_invitations_on_open(space.id, &server).await;
            tasks.track(server.catalog.clone().spawn_background());
            // Take the cursor before recovery: a Run this recovery fails must be
            // seen by the push follower too.
            let cursor = server.store.last_seq().await?;
            server.recover_interrupted_runs().await?;
            tasks.track(crate::push::spawn(Arc::clone(&server), cursor));
            tasks.track(
                crate::bot::expiry::spawn(
                    Arc::clone(&server.plane),
                    server.run_deps(),
                    server.subscribe_stopping(),
                )
                .await
                .map_err(HostingError::Task)?,
            );
            tasks.track(
                crate::bot::automation::spawn(Arc::clone(&server))
                    .await
                    .map_err(HostingError::Task)?,
            );
            if let Some(runtime) = server.worker_runtime.clone() {
                tasks.track(crate::workers::spawn(Arc::clone(&server), runtime));
            }
            server.runs.wake_all_deps(&server.run_deps());
            Ok::<(), HostingError>(())
        }
        .await;
        if let Err(error) = opened {
            Self::abort_server(&server, &tasks).await;
            return Err(error);
        }

        let router = server.router();
        Ok(Arc::new(SpaceRuntime {
            server,
            router,
            tasks,
        }))
    }

    /// Returns the running Space for one address and finishes any Member
    /// cleanup that committed while it was unavailable.
    pub(super) async fn space(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        let runtime = self.open_runtime(address).await?;
        let space = self
            .store
            .space_by_address(address)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if let Ok(pending) = self.store.pending_space_member_cleanups(space.id).await
            && !pending.is_empty()
        {
            self.start_pending_member_cleanup(space.id, Arc::clone(&runtime))
                .await;
        }
        Ok(runtime)
    }

    /// Opens or returns a Space runtime without running pending Member cleanup.
    pub(super) async fn open_runtime(
        self: &Arc<Self>,
        address: &str,
    ) -> Result<Arc<SpaceRuntime>, StatusCode> {
        if self.role == Role::Host {
            return Err(StatusCode::MISDIRECTED_REQUEST);
        }
        #[cfg(feature = "postgres")]
        if self
            .cluster_node
            .as_ref()
            .is_some_and(|node| node.is_draining() || node.is_fenced())
        {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let space = self
            .store
            .space_by_address(address)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
            .ok_or(StatusCode::NOT_FOUND)?;
        if space.deleted_at.is_some() || space.status != "active" {
            return Err(StatusCode::NOT_FOUND);
        }
        if let Some(runtime) = self.spaces.lock().await.get(&space.id).cloned() {
            return Ok(runtime);
        }
        #[cfg(feature = "postgres")]
        if self.proxy.deployment().is_cluster() {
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
        let cell = self
            .opening
            .lock()
            .await
            .entry(space.id)
            .or_insert_with(|| Arc::new(tokio::sync::OnceCell::new()))
            .clone();
        let result = cell
            .get_or_init(|| async {
                #[cfg(feature = "test-support")]
                pause_open(space.id).await;
                let current = self.store.space(space.id).await.ok().flatten();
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
                #[cfg(feature = "postgres")]
                if self
                    .cluster_node
                    .as_ref()
                    .is_some_and(|node| node.is_fenced())
                {
                    self.opening.lock().await.remove(&space.id);
                    Self::abort_runtime(runtime).await;
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                let mut spaces = self.spaces.lock().await;
                let current = self
                    .store
                    .space(space.id)
                    .await
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                if current.is_none_or(|current| {
                    current.deleted_at.is_some() || current.status != "active"
                }) {
                    drop(spaces);
                    self.opening.lock().await.remove(&space.id);
                    Self::abort_runtime(runtime).await;
                    return Err(StatusCode::NOT_FOUND);
                }
                #[cfg(feature = "postgres")]
                if self
                    .cluster_node
                    .as_ref()
                    .is_some_and(|node| node.is_fenced())
                {
                    drop(spaces);
                    self.opening.lock().await.remove(&space.id);
                    Self::abort_runtime(runtime).await;
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                spaces.insert(space.id, Arc::clone(runtime));
                Ok(Arc::clone(runtime))
            }
            Err(error) => {
                // A failed open leaves no cached failure: the next request
                // tries again after a transient disk or lock problem.
                self.opening.lock().await.remove(&space.id);
                tracing::warn!(
                    target: "neha::hosting",
                    space = %space.id,
                    error = %error,
                    "a Space could not be opened"
                );
                #[cfg(feature = "postgres")]
                if self
                    .cluster_node
                    .as_ref()
                    .is_some_and(|node| node.is_fenced())
                {
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                #[cfg(feature = "postgres")]
                let status = if self.proxy.deployment().is_cluster() {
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

    /// Releases one Space during a bounded Pod drain.
    pub(super) async fn drain_space(&self, id: Id) {
        if let Err(error) = self.unload_runtime(id, true, false).await {
            tracing::warn!(
                target: "neha::cluster",
                event = "cluster.drain_space_failed",
                space = %id,
                error = %error,
                "the Space could not finish its drain checkpoint"
            );
        }
    }

    /// Runs fencing, idle passivation, and the elected wakeup scan.
    #[cfg(feature = "postgres")]
    pub(super) async fn cluster_round(
        self: &Arc<Self>,
        scan_wakeups: bool,
    ) -> Result<(), HostingError> {
        let Some(node) = &self.cluster_node else {
            if self.proxy.deployment().is_cluster() {
                self.retry_control_round().await?;
            }
            if scan_wakeups {
                self.auth_state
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
                    runtime.server.close();
                }
            }
            for id in spaces {
                let _ = self.unload_runtime(id, false, false).await;
            }
            return Ok(());
        }
        self.retry_control_round().await?;
        if scan_wakeups {
            self.retry_pending_directory_syncs().await;
            self.auth_state
                .sweep()
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
        }
        let closed = self
            .spaces
            .lock()
            .await
            .iter()
            .filter(|(_, runtime)| {
                runtime.server.is_closed() || runtime.server.ownership.assert_live().is_err()
            })
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in closed {
            if let Err(error) = self.unload_runtime(id, true, false).await {
                tracing::warn!(
                    target: "neha::cluster",
                    event = "cluster.unload_space_failed",
                    space = %id,
                    error = %error,
                    "a closed Space could not finish its unload checkpoint"
                );
            }
        }
        if self.proxy.deployment().is_cluster() && !node.is_draining() {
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
                .filter(|(_, runtime)| runtime.server.passivation_due(idle_window))
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for id in idle {
                if let Err(error) = self.unload_runtime(id, true, true).await {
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
    async fn unload_runtime(
        &self,
        id: Id,
        release: bool,
        prepare_passivation: bool,
    ) -> Result<(), HostingError> {
        let shutdown = {
            let mut shutdowns = self.shutdowns.lock().await;
            Arc::clone(
                shutdowns
                    .entry(id)
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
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
            return Ok(());
        };
        // Sessions are process-local: settle every open slice while the store
        // is still open, or a rolling upgrade loses up to one slice per Worker.
        // Refuse new work and let the accepted computer-socket handlers end
        // before settling, so a handshake still in `on_connected` cannot open a
        // session after the flush and leave it unbilled.
        if let Some(meter) = runtime.server.compute_meter() {
            meter.stop_accepting();
        }
        runtime.server.close();
        runtime.server.runs.shutdown().await;
        runtime.tasks.shutdown().await;
        runtime.server.wait_for_accepted_sockets().await;
        if let Some(meter) = runtime.server.compute_meter() {
            meter.flush_all().await;
        }
        let checkpoint_result = if release {
            let _ = Self::park_workers(&runtime).await;
            if prepare_passivation {
                runtime.server.store.prepare_passivation().await
            } else {
                runtime.server.store.checkpoint().await
            }
        } else {
            Ok(())
        };
        self.spaces.lock().await.remove(&id);
        drop(runtime);
        checkpoint_result?;
        Ok(())
    }

    /// Scans due wakeups once and activates cold Spaces without a Gateway.
    #[cfg(feature = "postgres")]
    async fn wake_round(self: &Arc<Self>) -> Result<(), HostingError> {
        if !self.proxy.deployment().is_cluster()
            || self
                .cluster_node
                .as_ref()
                .is_some_and(|node| node.is_draining())
        {
            return Ok(());
        }
        let Some(pool) = &self.cluster_pool else {
            return Ok(());
        };
        let candidates = self
            .store
            .all_spaces()
            .await?
            .into_iter()
            .filter(|space| space.deleted_at.is_none() && space.status == "active")
            .map(|space| space.id)
            .collect::<Vec<_>>();
        let Some(mut scanner) = crate::postgres::cluster::try_wake_scanner_lock(pool)
            .await
            .map_err(|error| {
                HostingError::Message(format!("the wakeup scanner lock failed: {error}"))
            })?
        else {
            return Ok(());
        };
        let due = crate::postgres::cluster::due_wakeups_in(&mut scanner, &candidates)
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
            match self.store.try_maintenance_lock().await {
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
        let Some(space) = self.store.space(id).await? else {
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
        runtime.server.wake();
        Ok(())
    }

    /// Activates one restored Space and synchronously finishes Member cleanup.
    pub(super) async fn unfreeze_space_local(self: &Arc<Self>, id: Id) -> Result<(), HostingError> {
        if self.role == Role::Host {
            return Err(HostingError::OwnerMoved);
        }
        let space = self
            .store
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status == "active")
            .ok_or(HostingError::NotFound("no such Space"))?;
        #[cfg(feature = "test-support")]
        let _done = UnfreezeDoneGuard(take_unfreeze_done(id));
        let runtime = self.open_runtime(&space.address).await.map_err(|status| {
            if status == StatusCode::MISDIRECTED_REQUEST {
                HostingError::OwnerMoved
            } else {
                HostingError::Unavailable(format!("the Space could not be opened ({status})"))
            }
        })?;
        runtime.server.wake();
        #[cfg(feature = "test-support")]
        pause_unfreeze_cleanup(id).await;
        if let Err(error) = self.cleanup_pending_members(id, &runtime).await {
            self.stop_space_runtime(id).await;
            if let Some(current) = self.store.space(id).await?
                && (current.status != "active" || current.deleted_at.is_some())
            {
                return Err(HostingError::Unavailable(
                    "the Space was disabled while unfreezing".to_owned(),
                ));
            }
            return Err(error);
        }
        if let Some(current) = self.store.space(id).await?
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
            .proxy
            .sign_internal(&method, &uri, &host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        let response = self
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
            .proxy
            .sign_internal(&axum::http::Method::POST, &uri, &host)
            .ok_or_else(|| {
                HostingError::Message("the Gateway secret is not configured".to_owned())
            })?;
        let response = self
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

    /// Stops every Hosted Computer worker before a Space stops serving.
    async fn park_workers(runtime: &SpaceRuntime) -> Result<(), HostingError> {
        runtime.server.close();
        let computers: Vec<Id> = runtime
            .server
            .state
            .read()
            .map(|state| {
                state
                    .computers
                    .values()
                    .filter(|computer| computer.kind == "hosted")
                    .map(|computer| computer.id)
                    .collect()
            })
            .unwrap_or_default();
        let Some(workers) = runtime.server.worker_runtime.clone() else {
            return Ok(());
        };
        for computer in computers {
            // This pass runs after the Space closed, but a reconcile task may
            // still be finishing a Supervisor call for this Computer.
            let _lifecycle = workers.lock_lifecycle(computer).await;
            workers.stop(computer).await.map_err(|error| {
                tracing::warn!(
                    target: "neha::hosting",
                    computer = %computer,
                    error = %error,
                    "a Hosted Computer worker did not stop for a frozen Space"
                );
                HostingError::Unavailable("a Hosted Computer worker could not stop".to_owned())
            })?;
        }
        Ok(())
    }

    /// Closes a partially activated Space and releases its lease.
    async fn abort_server(server: &Arc<SpaceServer>, tasks: &crate::space_tasks::SpaceTasks) {
        server.close();
        server.runs.shutdown().await;
        tasks.shutdown().await;
        let _ = server.store.checkpoint().await;
    }

    /// Closes a fully constructed runtime that failed a later activation step.
    pub(super) async fn abort_runtime(runtime: &SpaceRuntime) {
        Self::abort_server(&runtime.server, &runtime.tasks).await;
    }

    /// Disables or restores one Space for an Operator.
    pub async fn set_space_disabled(
        self: &Arc<Self>,
        operator: &HostAccount,
        id: Id,
        disabled: bool,
    ) -> Result<HostSpace, HostingError> {
        self.require_fresh_operator(operator, "only an Operator can administer Spaces")
            .await?;
        let lifecycle = self.restore_lifecycle_lock(id).await;
        let _lifecycle = lifecycle.lock().await;
        let _space = self.space_change_lock(id).await?;
        let mut space = self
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
            let target = if self.proxy.deployment().is_cluster() {
                self.owner(id).await?
            } else {
                control::Owner::Local { epoch: 0 }
            };
            let epoch = self.fence_space_with_worker_cleanup(id, true).await?;
            let was_active = space.status == "active";
            if was_active {
                {
                    let _spaces = self.spaces.lock().await;
                    if !self.store.set_space_status(id, "disabled").await? {
                        return Err(HostingError::NotFound("no such Space"));
                    }
                }
            }
            space.status = "disabled".to_owned();
            if self.proxy.deployment().is_cluster() {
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
                if !self.store.set_space_status(id, "active").await? {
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
        if let Err(error) = self.store.set_space_status(id, "disabled").await {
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
        let target = if self.proxy.deployment().is_cluster() {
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
        if self.proxy.deployment().is_cluster() {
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
        let creating = self.store.spaces_by_status("creating").await?;
        for space in creating {
            match self.open_space(&space).await {
                Ok(runtime) => {
                    if let Err(error) = self.store.activate_space(space.id).await {
                        Self::abort_runtime(&runtime).await;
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

#[cfg(test)]
mod tests {
    use super::DrainPolicy;
    use super::*;
    use crate::config::Storage;
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    use crate::{AppendRequest, StoreError};
    use std::time::Duration;

    #[cfg(feature = "test-support")]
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
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        {
            let state = Arc::get_mut(&mut hosting).unwrap();
            state.role = Role::Space;
            state.proxy =
                crate::proxy::ProxyConfig::cluster_for_test("secret", "127.0.0.1/32").unwrap();
        }
        let space = Id::new();
        assert!(hosting.stop_space_workers_at(space, true, 7).await.is_err());
        Arc::get_mut(&mut hosting).unwrap().workers_disabled = true;
        assert!(hosting.stop_space_workers_at(space, true, 7).await.is_ok());
        Arc::get_mut(&mut hosting).unwrap().role = Role::Host;
        assert!(hosting.stop_space_workers_at(space, true, 7).await.is_err());
        assert_eq!(
            hosting.open_runtime("missing").await.err(),
            Some(StatusCode::MISDIRECTED_REQUEST)
        );
        assert!(hosting.purge_expired_spaces().await.is_err());
    }

    #[test]
    fn drain_defaults_to_eight_spaces_per_second() {
        assert_eq!(
            DrainPolicy::for_rate(8).interval,
            Duration::from_millis(125)
        );
        assert_eq!(
            DrainPolicy::for_rate(10).interval,
            Duration::from_millis(100)
        );
        assert_eq!(
            DrainPolicy::for_rate(0).interval,
            Duration::from_millis(125)
        );
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn drain_and_passivation_release_the_lease_and_remove_the_runtime() {
        let Some(url) = crate::postgres::test_database_url() else {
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
            let control = crate::postgres::control_pool_from(&pool).await.unwrap();
            let server = Arc::new(
                SpaceServer::open_postgres_for_test(
                    Home::open(directory.path().join(space.to_string())).unwrap(),
                    (*pool).clone(),
                    control,
                    space,
                )
                .await
                .unwrap(),
            );
            Arc::get_mut(&mut hosting)
                .expect("the test Hosting is not shared yet")
                .cluster_node = Some(server.cluster_node().unwrap());
            hosting.spaces.lock().await.insert(
                space,
                Arc::new(SpaceRuntime {
                    server,
                    router: Router::new(),
                    tasks: crate::space_tasks::SpaceTasks::new(),
                }),
            );
            if passivate {
                hosting.unload_runtime(space, true, true).await.unwrap();
            } else {
                hosting.drain_space(space).await;
            }
            assert!(!hosting.spaces.lock().await.contains_key(&space));
            let lease = crate::postgres::cluster::lease_for_test(&pool, space)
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
        let Some(url) = crate::postgres::test_database_url() else {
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
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
        let control = crate::postgres::control_pool_from(&pool).await.unwrap();
        let node =
            crate::postgres::cluster::ClusterNode::start(control, "127.0.0.1:7337".to_owned())
                .await
                .unwrap();
        Arc::get_mut(&mut hosting)
            .expect("the test Hosting is not shared yet")
            .cluster_node = Some(Arc::clone(&node));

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

    #[cfg(all(feature = "postgres", feature = "test-support"))]
    async fn open_postgres_runtime(
        root: std::path::PathBuf,
        pool: Arc<sqlx::postgres::PgPool>,
        space: Id,
    ) -> Arc<SpaceServer> {
        let control = crate::postgres::control_pool_from(&pool).await.unwrap();
        Arc::new(
            SpaceServer::open_postgres_for_test(
                Home::open(root).unwrap(),
                (*pool).clone(),
                control,
                space,
            )
            .await
            .unwrap(),
        )
    }

    #[cfg(all(feature = "postgres", feature = "test-support"))]
    async fn postgres_hosting()
    -> Option<(tempfile::TempDir, Arc<Hosting>, Arc<sqlx::postgres::PgPool>)> {
        let Some(url) = crate::postgres::test_database_url() else {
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

    #[cfg(all(feature = "postgres", feature = "test-support"))]
    fn invitation_event() -> neha::record::EventDraft {
        neha::record::EventDraft::new(
            neha::record::EventKind::InvitationChanged,
            neha::record::Author::User(Id::new()),
            serde_json::json!({}),
        )
    }

    #[cfg(all(feature = "postgres", feature = "test-support"))]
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
        Arc::get_mut(&mut hosting)
            .expect("the test Hosting is not shared yet")
            .cluster_node = failed_server.cluster_node();
        let healthy_before = crate::postgres::cluster::lease_for_test(&pool, healthy)
            .await
            .unwrap()
            .unwrap();
        let failed_tasks = crate::space_tasks::SpaceTasks::new();
        install_fatal_task_canceller(&failed_server, &failed_tasks);
        failed_tasks.spawn(std::future::pending());
        hosting.spaces.lock().await.insert(
            failed,
            Arc::new(SpaceRuntime {
                server: Arc::clone(&failed_server),
                router: Router::new(),
                tasks: failed_tasks.clone(),
            }),
        );
        hosting.spaces.lock().await.insert(
            healthy,
            Arc::new(SpaceRuntime {
                server: Arc::clone(&healthy_server),
                router: Router::new(),
                tasks: crate::space_tasks::SpaceTasks::new(),
            }),
        );

        failed_server.store.fail_after_apply_for_test();
        let error = crate::server::test_support::append_for_test(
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
        assert!(failed_server.is_closed());
        tokio::time::timeout(Duration::from_secs(1), async {
            while failed_tasks.running_for_test() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("a fatal projection cancels the Space's tracked tasks");

        hosting.cluster_round(true).await.unwrap();

        assert!(!hosting.spaces.lock().await.contains_key(&failed));
        assert!(hosting.spaces.lock().await.contains_key(&healthy));
        let failed_lease = crate::postgres::cluster::lease_for_test(&pool, failed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(failed_lease.0, None);
        assert_eq!(
            crate::postgres::cluster::lease_for_test(&pool, healthy)
                .await
                .unwrap()
                .unwrap(),
            healthy_before
        );
        crate::server::test_support::append_for_test(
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

    #[cfg(all(feature = "postgres", feature = "test-support"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn lost_lease_unload_preserves_the_new_owners_lease_and_fencing_token() {
        let Some((directory, mut hosting, pool)) = postgres_hosting().await else {
            return;
        };
        let space = Id::new();
        let old_server =
            open_postgres_runtime(directory.path().join("old-owner"), Arc::clone(&pool), space)
                .await;
        Arc::get_mut(&mut hosting)
            .expect("the test Hosting is not shared yet")
            .cluster_node = old_server.cluster_node();
        hosting.spaces.lock().await.insert(
            space,
            Arc::new(SpaceRuntime {
                server: Arc::clone(&old_server),
                router: Router::new(),
                tasks: crate::space_tasks::SpaceTasks::new(),
            }),
        );

        let bumped = crate::postgres::cluster::bump_fencing_token(&pool, space)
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
        let new_token = crate::postgres::cluster::fencing_token_for_test(&pool, space)
            .await
            .unwrap();
        assert!(new_token > bumped);
        let new_lease = crate::postgres::cluster::lease_for_test(&pool, space)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            new_lease.0,
            crate::server::test_support::pod_id_for_test(&new_server)
        );

        let error = crate::server::test_support::append_for_test(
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
        assert!(old_server.ownership.assert_live().is_err());
        assert!(!old_server.cluster_node().unwrap().is_fenced());

        hosting.cluster_round(false).await.unwrap();

        assert!(!hosting.spaces.lock().await.contains_key(&space));
        assert_eq!(
            crate::postgres::cluster::lease_for_test(&pool, space)
                .await
                .unwrap()
                .unwrap(),
            new_lease
        );
        crate::server::test_support::append_for_test(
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
}
