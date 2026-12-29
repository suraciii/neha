//! Live and offline Space directory reconciliation, drift sweeps, and
//! delegated local role repair.

use std::collections::HashMap;
use std::sync::Arc;

use neha::id::Id;
use neha::seq::Seq;

use neha_host::store::HostSpace;
#[cfg(feature = "postgres")]
use neha_host::types::DIRECTORY_DRIFT_CLUSTER_INTERVAL;
use neha_host::types::{DIRECTORY_DRIFT_SCAN_LIMIT, DIRECTORY_DRIFT_SYNC_LIMIT, HostingError};

use super::*;

impl DeploymentRuntime {
    /// Returns the per-Space in-process directory sync lock, pruning released
    /// entries so arbitrary Space identifiers cannot grow the table.
    pub(crate) async fn directory_sync_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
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
    pub(crate) async fn transfer_lock(&self, space_id: Id) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.transfer_locks.lock().await;
        if let Some(lock) = locks.get(&space_id).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(space_id, Arc::downgrade(&lock));
        lock
    }

    pub(crate) fn mark_directory_sync_pending(&self, space_id: Id) {
        if let Ok(mut pending) = self.pending_directory_syncs.lock() {
            pending.insert(space_id);
        }
    }

    pub(crate) fn clear_directory_sync_pending(&self, space_id: Id) {
        if let Ok(mut pending) = self.pending_directory_syncs.lock() {
            pending.remove(&space_id);
        }
    }

    pub(crate) fn cluster_fenced_or_draining(&self) -> bool {
        self.cp.is_shutting_down()
            || self.placement.is_fenced()
            || self.placement.is_node_draining()
    }

    #[cfg(feature = "postgres")]
    pub(crate) fn cluster_drift_reconcile_due(&self) -> bool {
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_cluster_run
            .is_none_or(|last| last.elapsed() >= DIRECTORY_DRIFT_CLUSTER_INTERVAL)
    }

    #[cfg(feature = "postgres")]
    pub(crate) fn mark_cluster_drift_reconcile_ran(&self) {
        self.directory_drift
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_cluster_run = Some(std::time::Instant::now());
    }

    /// Retries Space directory syncs that previously failed after a Record
    /// commit (`UserSetRole` / `UserTransfer`), so failed syncs converge
    /// automatically in the background without requiring client retry.
    pub(crate) async fn retry_pending_directory_syncs(&self) {
        let pending = match self.pending_directory_syncs.lock() {
            Ok(mut set) => std::mem::take(&mut *set),
            Err(_) => return,
        };
        for space_id in pending {
            let result =
                match tokio::time::timeout(BACKGROUND_STEP_TIMEOUT, self.sync_space_id(space_id))
                    .await
                {
                    Ok(result) => result,
                    Err(_) => Err(HostingError::Message(
                        "the Space directory sync timed out".to_owned(),
                    )),
                };
            match result {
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
    pub(crate) async fn reconcile_drifted_space_directories(&self) {
        if self.cluster_fenced_or_draining() {
            return;
        }
        let spaces = match tokio::time::timeout(
            BACKGROUND_STEP_TIMEOUT,
            self.cp.spaces().spaces_by_status(SpaceStatus::Active),
        )
        .await
        {
            Ok(Ok(spaces)) => spaces,
            Ok(Err(error)) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.directory_drift_scan_failed",
                    error = %error,
                    "could not list active Spaces for directory drift recovery"
                );
                return;
            }
            Err(_) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.directory_drift_scan_failed",
                    "the active-Space scan timed out"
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
            .try_read()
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
            match tokio::time::timeout(
                BACKGROUND_STEP_TIMEOUT,
                self.cp.space_backend.roster_watermarks(&cold_ids),
            )
            .await
            {
                Ok(Ok(watermarks)) => watermarks,
                Ok(Err(error)) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.directory_drift_watermark_failed",
                        error = %error,
                        "could not read Space roster watermarks for drift recovery"
                    );
                    HashMap::new()
                }
                Err(_) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.directory_drift_watermark_failed",
                        "reading Space roster watermarks timed out"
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
            let synced = match tokio::time::timeout(
                BACKGROUND_STEP_TIMEOUT,
                self.sync_space(&space),
            )
            .await
            {
                Ok(result) => result,
                Err(_) => Err(HostingError::Message(
                    "the drifted Space directory sync timed out".to_owned(),
                )),
            };
            if let Err(error) = synced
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
    pub(crate) async fn repair_local_identity_roles(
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
    pub(crate) async fn sync_directory(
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
                    .spaces()
                    .upgrade_transfer_to_directory_lock(lock, space.id)
                    .await?
            }
            None => self.cp.spaces().lock_directory(space.id).await?,
        };
        let fresh_space = self
            .cp
            .spaces()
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
            .spaces()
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
    /// Uses `try_read` on `self.spaces` so management actions (such as delete
    /// during a concurrent open) never stall waiting for `self.spaces` when
    /// the offline backend can read the durable Record directly.
    pub(crate) async fn sync_space_checked(&self, space: &HostSpace) -> Result<bool, HostingError> {
        let runtime = self
            .spaces
            .try_read()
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
            .try_read()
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
            if synced && let Some(fresh) = self.cp.spaces().space(spaces[idx].id).await? {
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
            .spaces()
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.sync_space(&space).await
    }

    /// Reconciles one Space by id, upgrading a caller's held transfer lock into
    /// the directory lock on the same database transaction.
    pub(crate) async fn sync_space_id_with_transfer_lock(
        &self,
        space_id: Id,
        transfer_lock: store::HostSpaceTransferLock,
    ) -> Result<(), HostingError> {
        let space = self
            .cp
            .spaces()
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        let runtime = self.spaces.read().await.get(&space_id).cloned();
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
}
