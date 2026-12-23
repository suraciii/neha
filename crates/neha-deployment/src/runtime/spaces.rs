//! Space CRUD, suspension/restore, retention purge, and onboarding flows.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::time::Timestamp;
use neha_space::config::Storage;

use neha_host::control_plane::address::validate;
use neha_host::store::{HostAccount, HostError, HostSpace};
use neha_host::types::{HostingError, SPACE_RETENTION, personal_space_name};

use super::*;

/// How long a Space row may stay `creating` before maintenance treats it as an
/// orphan left by a create or cold bootstrap that crashed.
const ORPHAN_CREATING_SPACE_AGE: Duration = Duration::from_secs(10 * 60);

/// The longest Space name, in characters.
const SPACE_NAME_LIMIT: usize = 64;

/// Cleans a computer-derived default Space name; `None` when nothing usable
/// is left. Control characters are dropped because the name reaches the page
/// and the record, and the result is bounded in characters so a multi-byte
/// name never splits.
fn clean_default_space_name(raw: &str) -> Option<String> {
    let filtered: String = raw
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = filtered.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded: String = trimmed.chars().take(SPACE_NAME_LIMIT).collect();
    let bounded = bounded.trim_end();
    (!bounded.is_empty()).then(|| bounded.to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FencedStopKind {
    Freeze,
    Delete,
}

enum FencedStopError {
    Control(HostingError),
    Workers(String),
}

#[cfg(any(test, feature = "test-support"))]
static FAIL_NEXT_DATABASE_PURGE: std::sync::Mutex<Option<HashSet<Id>>> =
    std::sync::Mutex::new(None);

/// Forces one Space database purge to fail after public snapshots are removed.
#[cfg(test)]
pub(crate) fn fail_next_database_purge_for_test(space_id: Id) {
    FAIL_NEXT_DATABASE_PURGE
        .lock()
        .expect("database purge failures")
        .get_or_insert_with(HashSet::new)
        .insert(space_id);
}

#[cfg(any(test, feature = "test-support"))]
fn take_database_purge_failure(space_id: Id) -> bool {
    FAIL_NEXT_DATABASE_PURGE
        .lock()
        .expect("database purge failures")
        .as_mut()
        .is_some_and(|failures| failures.remove(&space_id))
}

impl DeploymentRuntime {
    /// Captures the pre-fence Owner on Cluster and bumps the fencing token
    /// with durable Worker cleanup.
    async fn prepare_fenced_stop(
        &self,
        id: Id,
        ignore_owner_lookup_error: bool,
    ) -> Result<(control::Owner, u64), HostingError> {
        let target = match &self.placement {
            SpacePlacement::InProcess { .. } => control::Owner::Local { epoch: 0 },
            SpacePlacement::Cluster { .. } => {
                #[cfg(feature = "postgres")]
                {
                    if ignore_owner_lookup_error {
                        self.owner(id).await.unwrap_or(control::Owner::Unavailable)
                    } else {
                        self.owner(id).await?
                    }
                }
                #[cfg(not(feature = "postgres"))]
                {
                    let _ = ignore_owner_lookup_error;
                    control::Owner::Unavailable
                }
            }
        };
        let epoch = self.fence_space_with_worker_cleanup(id, true).await?;
        let target = match target {
            control::Owner::Local { .. } => control::Owner::Local { epoch },
            target => target,
        };
        Ok((target, epoch))
    }

    /// Stops a fenced Space's runtime and workers locally (in-process) or via
    /// durable Owner control (Cluster).
    ///
    /// In-process ordering intentionally differs by operation: delete stops
    /// workers before unloading the runtime, whereas freeze stops the runtime
    /// before stopping workers.
    async fn stop_fenced_space(
        &self,
        id: Id,
        kind: FencedStopKind,
        target: control::Owner,
        epoch: u64,
        stop_local_runtime: bool,
    ) -> Result<(), FencedStopError> {
        match &self.placement {
            SpacePlacement::Cluster { .. } => {
                let request = match kind {
                    FencedStopKind::Freeze => control::ControlRequest::Freeze {
                        space_id: id,
                        epoch,
                    },
                    FencedStopKind::Delete => control::ControlRequest::Delete {
                        space_id: id,
                        epoch,
                    },
                };
                self.deliver_control_to(request, target, true)
                    .await
                    .map(|_| ())
                    .map_err(FencedStopError::Control)
            }
            SpacePlacement::InProcess { .. } => match kind {
                FencedStopKind::Delete => {
                    let workers = self
                        .stop_space_workers_at(id, true, epoch)
                        .await
                        .map_err(FencedStopError::Workers);
                    if stop_local_runtime {
                        self.stop_space_runtime(id).await;
                    }
                    workers
                }
                FencedStopKind::Freeze => {
                    if stop_local_runtime {
                        self.stop_space_runtime(id).await;
                    }
                    self.stop_space_workers_at(id, true, epoch)
                        .await
                        .map_err(FencedStopError::Workers)
                }
            },
        }
    }

    /// Runs one cross-process maintenance round and reports whether this Pod
    /// acquired at least one of its maintenance locks and ran that part.
    ///
    /// The round holds two independent leases: a per-compute-pool lease for
    /// every task that touches Spaces, and the deployment-wide lease for the
    /// pool-agnostic tasks. Pool tasks only ever inspect Spaces in this
    /// process's pool, so a pool's runner can never command another pool's
    /// Supervisor or purge another pool's Space row.
    pub(crate) async fn maintenance_round(self: &Arc<Self>) -> Result<bool, HostingError> {
        // Drain this process's failed post-Record directory syncs first so
        // every Pod self-heals its own failed role/transfer syncs even when
        // another Pod holds the cross-process maintenance lease.
        self.retry_pending_directory_syncs().await;
        if self.placement.hosts_spaces() {
            // Reclaim opens whose request was cancelled after initialization
            // but before publication; it is Pod-local state and needs no
            // cross-process maintenance lease.
            self.reclaim_orphaned_opening().await;
        }
        if !self.placement.hosts_spaces() {
            // A stateless Host holds no compute-pool lease, but it creates
            // `creating` rows across its pools; forget the ones a crashed
            // create left behind.
            background_step(
                "orphan creating Space cleanup",
                self.forget_orphaned_creating_spaces(),
            )
            .await?;
            return Ok(false);
        }
        let mut ran = false;
        let pool_lock = background_step("maintenance pool lock", async {
            self.cp
                .store
                .try_pool_maintenance_lock(&self.compute_pool)
                .await
                .map_err(HostingError::from)
        })
        .await?;
        if let Some(_lease) = pool_lock {
            background_step(
                "orphan creating Space cleanup",
                self.forget_orphaned_creating_spaces(),
            )
            .await?;
            background_step(
                "pending worker cleanup retry",
                self.retry_pending_worker_cleanups(),
            )
            .await?;
            background_step(
                "pending member cleanup retry",
                self.retry_pending_member_cleanups(),
            )
            .await?;
            background_step("expired Space purge", self.purge_expired_spaces()).await?;
            ran = true;
        }
        let deployment_lock = background_step("maintenance lock", async {
            self.cp
                .store
                .try_maintenance_lock()
                .await
                .map_err(HostingError::from)
        })
        .await?;
        if let Some(_lease) = deployment_lock {
            background_step("auth state sweep", async {
                self.cp
                    .auth_state
                    .sweep()
                    .await
                    .map_err(|error| HostingError::Message(error.to_string()))
            })
            .await?;
            self.reconcile_drifted_space_directories().await;
            ran = true;
        }
        Ok(ran)
    }

    /// Removes every database, File store, and local-directory artifact for a
    /// `creating` Space whose import or bootstrap did not complete.
    pub(super) async fn cleanup_creating_space_artifacts(&self, space_id: Id) -> bool {
        let mut cleaned = true;
        #[cfg(feature = "postgres")]
        let is_postgres = self.cp.cluster_pool.is_some();
        #[cfg(not(feature = "postgres"))]
        let is_postgres = false;
        if is_postgres {
            #[cfg(feature = "postgres")]
            if let Some(pool) = self.cp.cluster_pool.as_ref()
                && let Err(error) =
                    neha_space::transfer::cleanup_postgres_space_rows(pool, space_id).await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.import.row_cleanup_failed",
                    space = %space_id,
                    error = %error,
                    "a creating Space's database rows could not be removed"
                );
                cleaned = false;
            }
            match &self.cp.storage {
                Storage::S3(base) => {
                    if let Err(error) = neha_blob::blobs::purge_s3_space(base, space_id).await {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.space.import.blob_cleanup_failed",
                            space = %space_id,
                            error_kind = error.kind(),
                            "a creating Space's File store objects could not be purged"
                        );
                        cleaned = false;
                    }
                }
                Storage::Local => {}
            }
        } else {
            neha_space::transfer::cleanup_sqlite_space_dir(&self.space_path(space_id));
            self.cleanup_sqlite_import_staging_dirs(space_id);
        }
        if self.remove_space_directory(space_id).await.is_err() {
            cleaned = false;
        }
        cleaned
    }

    /// Removes any sibling `<space_id>.import-*` staging directories left behind
    /// by a crashed SQLite import.
    fn cleanup_sqlite_import_staging_dirs(&self, space_id: Id) {
        let spaces_root = self.cp.config.root.join("spaces");
        let prefix = format!("{space_id}.import-");
        let Ok(entries) = std::fs::read_dir(&spaces_root) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| name.starts_with(&prefix)) {
                neha_space::transfer::cleanup_sqlite_space_dir(&entry.path());
            }
        }
    }

    /// Forgets `creating` Space rows older than the orphan window.
    ///
    /// A live create finishes well inside the window, and a long-running import
    /// keeps both its local `in_flight_imports` entry and its `created_at`
    /// heartbeat fresh. A Space-hosting Pod cleans only its own compute pool,
    /// because another pool's rows belong to that pool's Pods; a stateless Host
    /// cleans only the pools it may place new Spaces in. Residual database
    /// rows, S3 objects, and local directories are purged before the Host row
    /// is forgotten; if artifact cleanup fails, the row is kept for retry.
    pub(crate) async fn forget_orphaned_creating_spaces(&self) -> Result<(), HostingError> {
        let now = Timestamp::now().as_microseconds();
        let age = i64::try_from(ORPHAN_CREATING_SPACE_AGE.as_micros()).unwrap_or(i64::MAX);
        let cutoff = now.saturating_sub(age);
        let creating = self.cp.store.spaces_by_status("creating").await?;
        for space in creating {
            if space.created_at >= cutoff {
                continue;
            }
            if self
                .in_flight_imports
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(&space.id)
            {
                continue;
            }
            let managed = if self.placement.hosts_spaces() {
                space.compute_pool == self.compute_pool
            } else {
                self.placement.is_stateless_host()
                    && self.compute_pools.contains(&space.compute_pool)
            };
            if !managed {
                continue;
            }
            // Re-check status and timestamp right before purging artifacts so a
            // concurrent activation or heartbeat touch cannot be clobbered.
            let Some(current) = self.cp.store.space(space.id).await? else {
                continue;
            };
            if current.status != "creating" || current.created_at >= cutoff {
                continue;
            }
            if !self.cleanup_creating_space_artifacts(space.id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.orphan_creating_cleanup_failed",
                    space = %space.id,
                    "an orphaned creating Space's artifacts could not be purged; its row was retained for retry"
                );
                continue;
            }
            self.cp.store.forget_space(space.id).await?;
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.orphan_creating_forgotten",
                space = %space.id,
                age_seconds = now.saturating_sub(space.created_at) / 1_000_000,
                "a Space reserved but never activated was forgotten after the orphan window"
            );
        }
        Ok(())
    }

    /// Refuses new Space allocation while a previous release's Space Pod is
    /// live.
    ///
    /// An N-1 Space Pod has no compute-pool filters or ownership guard, so it
    /// could touch a newer pool's rows or dial a remote pool's overlapping Pod
    /// IPs. Default-only deployments keep creating Spaces because they never
    /// have a non-default candidate; a deployment that wants non-default pools
    /// must finish the rollout's contract first.
    pub(crate) async fn ensure_compute_pool_allocation_is_safe(&self) -> Result<(), HostingError> {
        let default_pool = neha_host_api::store::default_compute_pool();
        if !self.compute_pools.iter().any(|pool| pool != &default_pool) {
            return Ok(());
        }
        if let Some(reason) = self.cp.store.compute_pool_allocation_blocker().await? {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.compute_pool_unavailable",
                pools = ?self.compute_pools,
                reason = %reason,
                "new Space creation into non-default compute pools waits for the rollout contract"
            );
            return Err(HostingError::ComputePoolUnavailable(reason));
        }
        Ok(())
    }

    /// Creates one Space and its owner Membership.
    pub async fn create_space(
        self: &Arc<Self>,
        owner: &HostAccount,
        name: &str,
        address: Option<&str>,
    ) -> Result<HostSpace, HostingError> {
        self.create_space_with_host(owner, name, address, None)
            .await
    }

    /// Creates one Space with an optional Operator-configured custom hostname.
    pub async fn create_space_with_host(
        self: &Arc<Self>,
        owner: &HostAccount,
        name: &str,
        address: Option<&str>,
        custom_host: Option<&str>,
    ) -> Result<HostSpace, HostingError> {
        self.cp.reject_single_origin_mutation()?;
        self.create_space_inner(owner, name, address, custom_host, false)
            .await
    }

    /// Sets or clears one Space's custom domain (Operator only) and evicts any
    /// cached Space runtime so subsequent requests open with the new origin.
    pub async fn set_space_custom_host(
        self: &Arc<Self>,
        operator: &HostAccount,
        id: Id,
        custom_host: Option<&str>,
    ) -> Result<HostSpace, HostingError> {
        self.cp
            .require_fresh_operator(operator, "only an Operator can change a Space domain")
            .await?;
        self.cp.reject_single_origin_mutation()?;
        let normalized = match custom_host.map(str::trim).filter(|value| !value.is_empty()) {
            Some(raw) => {
                if !self.cp.policy.allow_custom_space_domains {
                    return Err(HostingError::Forbidden(
                        "custom Space domains are disabled on this deployment; set NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1 to enable them",
                    ));
                }
                Some(self.cp.validate_custom_space_host(raw)?)
            }
            None => None,
        };
        let _space = self.cp.space_change_lock(id).await?;
        let updated = self
            .cp
            .store
            .set_space_custom_host(id, normalized.as_deref())
            .await?;
        self.stop_space_runtime(id).await;
        if let Err(error) = self
            .deliver_control(super::control::ControlRequest::SpaceDomainChanged { space_id: id })
            .await
        {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.domain_evict_failed",
                space = %id,
                error = %error,
                "could not evict remote Space runtime after domain update"
            );
        }
        Ok(updated)
    }

    pub(crate) async fn create_space_inner(
        self: &Arc<Self>,
        owner: &HostAccount,
        name: &str,
        address: Option<&str>,
        custom_host: Option<&str>,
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
        if name.is_empty() || name.chars().count() > SPACE_NAME_LIMIT {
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
        let custom_host = match custom_host.map(str::trim).filter(|value| !value.is_empty()) {
            Some(raw) => {
                if single_default {
                    return Err(HostingError::Message(
                        "custom Space domains are only available in multi-Space deployments"
                            .to_owned(),
                    ));
                }
                self.cp
                    .require_fresh_operator(owner, "only an Operator can set a custom Space domain")
                    .await?;
                Some(self.cp.validate_custom_space_host(raw)?)
            }
            None => None,
        };
        let id = Id::new();
        // A SingleOrigin deployment's one default Space always belongs to the
        // default pool, so an upgraded single-cluster deployment is unchanged.
        let space = if single_default {
            self.cp
                .store
                .reserve_space_in_pool(
                    id,
                    &address,
                    name,
                    owner.id,
                    owner.space_quota,
                    self.cp.policy.max_spaces,
                    &neha_host_api::store::default_compute_pool(),
                )
                .await?
        } else {
            self.ensure_compute_pool_allocation_is_safe().await?;
            self.cp
                .store
                .reserve_space_in_least_loaded_pool_with_host(
                    id,
                    &address,
                    custom_host.as_deref(),
                    name,
                    owner.id,
                    owner.space_quota,
                    self.cp.policy.max_spaces,
                    &self.compute_pools,
                )
                .await?
        };
        #[cfg(any(test, feature = "test-support"))]
        if single_default {
            self.pause_default_reservation().await;
        }
        if self.placement.is_stateless_host() {
            if let Err(error) = self.finish_cold_space(&space, owner).await {
                if !single_default {
                    let _ = self.cp.store.forget_space(id).await;
                }
                return Err(error);
            }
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
                // Creation bypasses the routing admission: a stop that began
                // during the open must refuse this runtime instead of
                // publishing it after shutdown snapshotted the serving map.
                if let Some(error) = self.stopped_opening() {
                    self.abort_stopped_hosted(id, &runtime).await;
                    if !single_default {
                        let _ = self.cp.store.forget_space(id).await;
                        if !existed {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                    return Err(error);
                }
                // The host-database write must not run under the serving-map
                // lock: a fenced unload has to reach every runtime promptly.
                if let Err(error) = self.cp.store.activate_space(id).await {
                    runtime.abort().await;
                    if !single_default {
                        let _ = self.cp.store.forget_space(id).await;
                        if !existed {
                            let _ = std::fs::remove_dir_all(&path);
                        }
                    }
                    return Err(error.into());
                }
                {
                    let mut spaces = self.spaces.write().await;
                    // A stop that began during the activation write must not
                    // publish this runtime. The row is already active, so the
                    // next owner opens the Space on demand.
                    if self.stopped_opening().is_some() {
                        drop(spaces);
                        self.abort_stopped_hosted(id, &runtime).await;
                    } else {
                        spaces.insert(id, runtime);
                    }
                }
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
    pub(crate) async fn finish_cold_space(
        &self,
        space: &HostSpace,
        owner: &HostAccount,
    ) -> Result<(), HostingError> {
        if !neha_host::valid_compute_pool(&space.compute_pool) {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.invalid_compute_pool",
                space = %space.id,
                compute_pool = %space.compute_pool,
                "refusing cold bootstrap for an invalid stored compute pool"
            );
            // The stored value is internal state: never echo it, or a pool
            // name, to the caller.
            return Err(HostingError::Unavailable(
                "the Space could not be opened".to_owned(),
            ));
        }
        let _provisioning = self.cp.store.lock_space_directory(space.id).await?;
        let subject = self.cp.subject(space.id, owner.id);
        // The pool comes from the durable Host row, never from this process's
        // environment: a MultiSpace Host cold-provisions Spaces for every pool.
        self.cp
            .space_backend
            .provision_cold(space.id, &subject, &owner.display_name, &space.compute_pool)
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
    pub(crate) async fn refresh_directory_for(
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

        self.disable_space_channels(id).await?;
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
        let (target, epoch) = self.prepare_fenced_stop(id, false).await?;
        if let Err(error) = self
            .stop_fenced_space(id, FencedStopKind::Delete, target, epoch, true)
            .await
        {
            match error {
                FencedStopError::Control(error) => tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.delete_control_failed",
                    space = %id,
                    error = %error,
                    "a deleted Space's Owner notification will be retried"
                ),
                FencedStopError::Workers(error) => tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.delete_workers_failed",
                    space = %id,
                    error = %error,
                    "a deleted Space could not stop every worker; their cleanup will be retried"
                ),
            }
        }
        Ok(deleted)
    }

    /// Serializes restores of one Space without retaining arbitrary identifiers.
    pub(crate) async fn restore_lifecycle_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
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
        let retained = self
            .cp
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
        if retained.custom_host.is_some() && !self.cp.policy.allow_custom_space_domains {
            return Err(HostingError::Message(
                "this deleted Space has a custom domain while custom Space domains are disabled; \
                 clear its custom domain first or restart with NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1"
                    .to_owned(),
            ));
        }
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
        if !self.placement.hosts_spaces() {
            return Err(HostingError::Unavailable(
                "a stateless Host cannot purge Space state".to_owned(),
            ));
        }
        let now = Timestamp::now().as_microseconds();
        let before =
            now.saturating_sub(i64::try_from(SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX));
        // Purge only this process's compute pool: an expired Space of another
        // pool must be cleaned up by a Pod that can reach that pool's
        // Supervisor, or its volume would be orphaned.
        let deleted = self
            .cp
            .store
            .spaces_by_status("deleted")
            .await?
            .into_iter()
            .filter(|space| space.compute_pool == self.compute_pool)
            .collect::<Vec<_>>();
        let mut failed_workers = HashSet::new();
        for space in &deleted {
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
        let mut candidates = deleted
            .iter()
            .filter_map(|space| {
                space
                    .deleted_at
                    .filter(|at| *at <= before)
                    .map(|at| (at, space.id, space.address.clone()))
            })
            .collect::<Vec<_>>();
        candidates.sort_by_key(|(deleted_at, id, _)| (*deleted_at, *id));
        let mut purged = Vec::with_capacity(candidates.len());
        for (_, id, address) in candidates {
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
            if let Err(error) = self.purge_public_blobs(id).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_public_pages_failed",
                    space = %id,
                    error_kind = error.kind(),
                    "an expired Space's public snapshots and Bot template files could not be purged before its database"
                );
                continue;
            }
            #[cfg(any(test, feature = "test-support"))]
            let database_purge_failed = take_database_purge_failure(id);
            #[cfg(any(test, feature = "test-support"))]
            if database_purge_failed {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_database_failed",
                    space = %id,
                    "an injected failure retained the purged Space database"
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
    async fn purge_space_blobs(&self, id: Id) -> Result<(), neha_blob::blobs::BlobsError> {
        match &self.cp.storage {
            Storage::Local => Ok(()),
            Storage::S3(base) => neha_blob::blobs::purge_s3_space(base, id).await,
        }
    }

    /// Removes anonymous Page and Bot template snapshots plus Bot template
    /// files before the Space Record can disappear.
    async fn purge_public_blobs(&self, id: Id) -> Result<(), neha_blob::blobs::BlobsError> {
        let storage = self.cp.storage.for_space(id);
        if matches!(storage, Storage::Local) {
            self.validate_space_directory(id).await.map_err(|error| {
                neha_blob::blobs::BlobsError::Local(std::io::Error::other(error.to_string()))
            })?;
        }
        let blobs = neha_blob::blobs::Blobs::open(&self.space_path(id).join("blobs"), &storage)?;
        blobs.delete_all_public_pages().await?;
        blobs.delete_all_bot_templates().await?;
        blobs.delete_all_public_templates().await
    }

    /// Checks that one cold Space directory stays inside the Spaces root.
    async fn validate_space_directory(&self, id: Id) -> Result<bool, HostingError> {
        let spaces_root = self.cp.config.root.join("spaces");
        let path = self.space_path(id);
        if path.parent() != Some(spaces_root.as_path()) {
            return Err(HostingError::Message(
                "the Space directory is outside the Spaces root".to_owned(),
            ));
        }
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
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
        Ok(true)
    }

    /// Removes one cold Space directory without following a symlink outside the
    /// Spaces root. A missing directory is already in the requested state.
    pub(crate) async fn remove_space_directory(&self, id: Id) -> Result<(), HostingError> {
        if !self.validate_space_directory(id).await? {
            return Ok(());
        }
        tokio::fs::remove_dir_all(&self.space_path(id)).await?;
        Ok(())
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
            let (target, epoch) = self.prepare_fenced_stop(id, false).await?;
            let was_active = space.status == "active";
            if was_active {
                self.disable_space_channels(id).await?;
                if !self.cp.store.set_space_status(id, "disabled").await? {
                    return Err(HostingError::NotFound("no such Space"));
                }
            }
            space.status = "disabled".to_owned();
            if let Err(error) = self
                .stop_fenced_space(id, FencedStopKind::Freeze, target, epoch, was_active)
                .await
            {
                return Err(match error {
                    FencedStopError::Control(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.space.freeze_control_failed",
                            space = %id,
                            error = %error,
                            "a frozen Space's Owner notification will be retried"
                        );
                        HostingError::Unavailable(
                            "the Space is disabled, but Owner cleanup is incomplete; retry the freeze"
                                .to_owned(),
                        )
                    }
                    FencedStopError::Workers(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.space.freeze_workers_failed",
                            space = %id,
                            error = %error,
                            "a frozen Space could not remove every worker; their cleanup will be retried"
                        );
                        HostingError::Unavailable(
                            "the Space is disabled, but Worker cleanup is incomplete; retry the freeze"
                                .to_owned(),
                        )
                    }
                });
            }
        } else {
            if space.status == "disabled" {
                if !self.cp.store.set_space_status(id, "active").await? {
                    return Err(HostingError::NotFound("no such Space"));
                }
                // The row is active now; the record opened below must see it
                // that way instead of the disabled snapshot read above.
                space.status = "active".to_owned();
                if self.placement.is_stateless_host()
                    || (self.placement.is_cluster() && space.compute_pool != self.compute_pool)
                {
                    if let Err(error) = self.unfreeze_space_through_gateway(id).await {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.space.unfreeze_incomplete",
                            space = %id,
                            error = %error,
                            "the disabled Space could not be unfrozen through its compute pool"
                        );
                        self.compensate_failed_unfreeze(id).await;
                        return Err(HostingError::UnfreezeIncomplete(
                            neha_host::control_plane::routes::UNFREEZE_INCOMPLETE_MESSAGE
                                .to_owned(),
                        ));
                    }
                    return Ok(space);
                }
                let runtime = match self.open_runtime_for(&space).await {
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
        let (target, epoch) = match self.prepare_fenced_stop(id, true).await {
            Ok(prepared) => prepared,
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
        if let Err(error) = self
            .stop_fenced_space(id, FencedStopKind::Freeze, target, epoch, true)
            .await
        {
            match error {
                FencedStopError::Control(error) => tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.unfreeze_compensation_failed",
                    space = %id,
                    error = %error,
                    "the compensating Freeze remains pending"
                ),
                FencedStopError::Workers(error) => tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.unfreeze_compensation_failed",
                    space = %id,
                    error = %error,
                    "the compensating Worker cleanup remains pending"
                ),
            }
        }
    }

    /// Retries a Space a previous start reserved but never opened.
    pub(crate) async fn reconcile_spaces(self: &Arc<Self>) -> Result<(), HostingError> {
        let creating = self
            .cp
            .store
            .spaces_by_status("creating")
            .await?
            .into_iter()
            .filter(|space| space.compute_pool == self.compute_pool)
            .collect::<Vec<_>>();
        for space in creating {
            match self.open_space(&space).await {
                Ok(runtime) => {
                    if let Err(error) = self.cp.store.activate_space(space.id).await {
                        runtime.abort().await;
                        return Err(error.into());
                    }
                    self.spaces.write().await.insert(space.id, runtime);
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

    /// Returns the local path of a Space.
    pub fn space_path(&self, id: Id) -> PathBuf {
        self.cp.config.root.join("spaces").join(id.to_string())
    }

    /// Creates or finishes the default Space for an Operator Account.
    pub(crate) async fn ensure_default_space(
        self: &Arc<Self>,
        owner: &HostAccount,
    ) -> Result<HostSpace, HostingError> {
        self.ensure_default_space_named(owner, None).await
    }

    /// Creates or finishes the default Space for an Operator Account.
    ///
    /// `requested_name` comes from the Desktop setup request and is read only
    /// on a Local deployment. A Hosted Standalone or Cluster deployment keeps
    /// the Owner's display name (or `"Neha"`) and never takes a machine name.
    pub(crate) async fn ensure_default_space_named(
        self: &Arc<Self>,
        owner: &HostAccount,
        requested_name: Option<&str>,
    ) -> Result<HostSpace, HostingError> {
        let _default = self.default_space_lock.lock().await;
        let AddressMode::SingleOrigin { default_address } = &self.cp.policy.address_mode else {
            return Err(HostingError::Message(
                "this deployment has no default Space".to_owned(),
            ));
        };
        if let Some(space) = self.cp.store.space_by_address(default_address).await? {
            if space.status == "creating" {
                if self.placement.is_stateless_host() {
                    self.finish_cold_space(&space, owner).await?;
                    return self
                        .cp
                        .store
                        .space(space.id)
                        .await?
                        .ok_or(HostingError::NotFound("no such Space"));
                }
                let runtime = self.open_space(&space).await?;
                // Default activation bypasses the routing admission: a stop
                // that began during the open must not publish this runtime.
                if let Some(error) = self.stopped_opening() {
                    self.abort_stopped_hosted(space.id, &runtime).await;
                    return Err(error);
                }
                // The host-database write must not run under the serving-map
                // lock: a fenced unload has to reach every runtime promptly.
                if let Err(error) = self.cp.store.activate_space(space.id).await {
                    runtime.abort().await;
                    return Err(error.into());
                }
                {
                    let mut spaces = self.spaces.write().await;
                    if self.stopped_opening().is_some() {
                        drop(spaces);
                        self.abort_stopped_hosted(space.id, &runtime).await;
                    } else {
                        spaces.insert(space.id, runtime);
                    }
                }
                return self
                    .cp
                    .store
                    .space(space.id)
                    .await?
                    .ok_or(HostingError::NotFound("no such Space"));
            }
            return Ok(space);
        }
        let name = self.default_space_name(owner, requested_name);
        self.create_space_inner(owner, &name, Some(default_address), None, true)
            .await
    }

    /// Picks the first usable default Space name.
    ///
    /// Only a Local deployment reads the setup request and the computer name
    /// this deployment was started with. Every deployment falls back to the
    /// Owner's display name and then to `"Neha"`, so an unusable machine name
    /// can never block setup.
    fn default_space_name(&self, owner: &HostAccount, requested_name: Option<&str>) -> String {
        resolve_default_space_name(
            self.cp.proxy.deployment(),
            requested_name,
            self.default_local_space_name.as_deref(),
            &owner.display_name,
        )
    }

    /// Repairs a crash between Operator creation and default-Space activation.
    pub(crate) async fn recover_single_origin_space(self: &Arc<Self>) -> Result<(), HostingError> {
        if !self.cp.single_origin() || !self.cp.store.has_accounts().await? {
            return Ok(());
        }
        let owner = self.cp.store.operator_account().await?.ok_or_else(|| {
            HostingError::Message("the deployment has no Operator Account".to_owned())
        })?;
        let space = self.ensure_default_space(&owner).await?;
        if self.cp.proxy.deployment() == neha_space::config::DeploymentMode::Local {
            self.open_runtime_for(&space).await.map_err(|status| {
                HostingError::Unavailable(format!("the default Space returned {status}"))
            })?;
        }
        Ok(())
    }

    /// Joins the default Space in `SingleOrigin`, or creates a personal Space
    /// when `space_quota >= 1` in `Subdomain`, returning the URL to open.
    pub(crate) async fn complete_open_onboarding(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
    ) -> Option<String> {
        if self.cp.single_origin() {
            let Ok(Some(space_id)) = self.cp.default_space_id().await else {
                return None;
            };
            match self.cp.store.add_space_member(space_id, account.id).await {
                Ok(true) => {
                    if let Err(error) = self.cp.withdraw_desktop_session_tickets().await {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.desktop_session.withdraw_failed",
                            space = %space_id,
                            account = %account.id,
                            error = %error,
                            "the Desktop session ticket could not be withdrawn after a member joined"
                        );
                    }
                }
                Ok(false) => {}
                Err(_) => return None,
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
}

/// Picks the first usable name for a new default Space.
///
/// Only a Local deployment reads the Desktop request and the computer name
/// this deployment was started with. Every deployment falls back to the
/// Owner's display name and then to `"Neha"`, so an unusable machine name can
/// never block setup and a Hosted deployment never takes its Pod's hostname.
fn resolve_default_space_name(
    deployment: neha_space::config::DeploymentMode,
    requested_name: Option<&str>,
    injected_name: Option<&str>,
    owner_display_name: &str,
) -> String {
    if deployment == neha_space::config::DeploymentMode::Local {
        if let Some(name) = requested_name.and_then(clean_default_space_name) {
            return name;
        }
        if let Some(name) = injected_name.and_then(clean_default_space_name) {
            return name;
        }
    }
    let display_name = owner_display_name.trim();
    if display_name.is_empty() {
        "Neha".to_owned()
    } else {
        display_name.to_owned()
    }
}

#[cfg(test)]
mod default_space_name_tests {
    use super::{clean_default_space_name, resolve_default_space_name};
    use neha_space::config::DeploymentMode;

    #[test]
    fn a_local_space_prefers_the_request_then_the_computer_then_the_owner() {
        assert_eq!(
            resolve_default_space_name(
                DeploymentMode::Local,
                Some("  Alice's MacBook Pro  "),
                Some("Studio Mac"),
                "Owner",
            ),
            "Alice's MacBook Pro"
        );
        assert_eq!(
            resolve_default_space_name(
                DeploymentMode::Local,
                Some(" \t\n\u{7} "),
                Some("Studio Mac"),
                "Owner",
            ),
            "Studio Mac",
            "a blank request falls through to the computer name"
        );
        assert_eq!(
            resolve_default_space_name(DeploymentMode::Local, None, None, " Owner "),
            "Owner"
        );
        assert_eq!(
            resolve_default_space_name(DeploymentMode::Local, None, None, "   "),
            "Neha"
        );
    }

    #[test]
    fn a_hosted_space_never_takes_the_machine_name() {
        for deployment in [DeploymentMode::Standalone, DeploymentMode::Cluster] {
            assert_eq!(
                resolve_default_space_name(
                    deployment,
                    Some("Alice's MacBook Pro"),
                    Some("Studio Mac"),
                    "Owner",
                ),
                "Owner",
                "{deployment:?}"
            );
            assert_eq!(
                resolve_default_space_name(deployment, Some("Studio Mac"), Some("Studio Mac"), ""),
                "Neha",
                "{deployment:?}"
            );
        }
    }

    #[test]
    fn a_machine_name_is_cleaned_and_bounded_before_use() {
        assert_eq!(
            clean_default_space_name("  Studio\tMac\u{7}  ").as_deref(),
            Some("StudioMac")
        );
        assert_eq!(clean_default_space_name("   ").as_deref(), None);
        assert_eq!(clean_default_space_name("\u{0}\u{1b}").as_deref(), None);
        let long = "機".repeat(80);
        assert_eq!(
            clean_default_space_name(&long).unwrap().chars().count(),
            64,
            "bounded by character, never byte"
        );
        assert_eq!(
            clean_default_space_name(&format!("{}  ", "a".repeat(64))),
            Some("a".repeat(64))
        );
    }
}
