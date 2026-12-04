//! Hosting runtime lifecycle: create, rename, delete, restore, freeze, purge,
//! and the open/stop path that owns a Space's runtime.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use axum::http::StatusCode;
use neha::id::Id;
use neha::time::Timestamp;

use super::*;

impl Hosting {
    /// Creates one Space and its owner Membership.
    pub async fn create_space(
        self: &Arc<Self>,
        owner: &HostAccount,
        name: &str,
        address: Option<&str>,
    ) -> Result<HostSpace, HostingError> {
        // The Record may have transferred this Space before the host cache
        // heard about it. Refresh the Owner before authorizing the change.
        self.sync_open_directories().await?;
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
        let path = self.space_path(id);
        let existed = path.exists();
        match self.open_space(&space).await {
            Ok(runtime) => {
                let mut spaces = self.spaces.lock().await;
                if let Err(error) = self.store.activate_space(id).await {
                    drop(spaces);
                    let _ = self.store.forget_space(id).await;
                    if !existed {
                        let _ = std::fs::remove_dir_all(&path);
                    }
                    return Err(error.into());
                }
                spaces.insert(id, runtime);
                let mut space = space;
                space.status = "active".to_owned();
                Ok(space)
            }
            Err(error) => {
                let _ = self.store.forget_space(id).await;
                if !existed {
                    let _ = std::fs::remove_dir_all(&path);
                }
                Err(error)
            }
        }
    }

    /// Makes the host directory current for one management action from the
    /// durable Record. It never waits for a Space runtime or its opening
    /// entry, so an Owner cannot use the open window to act on a stale row.
    pub(super) async fn refresh_directory_for(
        &self,
        space: &HostSpace,
    ) -> Result<(), HostingError> {
        self.sync_directory_offline(space).await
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

        let deleted = self
            .store
            .delete_space(
                id,
                account.id,
                confirm_name,
                Timestamp::now().as_microseconds(),
            )
            .await?;
        self.stop_space_runtime(id).await;
        if let Err(error) = self.stop_space_workers(id, true).await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.delete_workers_failed",
                space = %id,
                error = %error,
                "a deleted Space could not stop every worker; their cleanup will be retried"
            );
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
        Self::require_operator(operator, "only an Operator can restore Spaces")?;
        let restoring = self.restore_lifecycle_lock(id).await;
        let _restoring = restoring.lock().await;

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
        let path = self.space_path(id);
        let metadata = tokio::fs::symlink_metadata(&path)
            .await
            .map_err(|_| HostingError::NotFound("the deleted Space directory is unavailable"))?;
        if !metadata.file_type().is_dir() {
            return Err(HostingError::NotFound(
                "the deleted Space directory is unavailable",
            ));
        }
        let unavailable = || HostingError::NotFound("the deleted Space directory is unavailable");
        let root = tokio::fs::canonicalize(&self.config.root)
            .await
            .map_err(|_| unavailable())?;
        let spaces_root = tokio::fs::canonicalize(self.config.root.join("spaces"))
            .await
            .map_err(|_| unavailable())?;
        let canonical = tokio::fs::canonicalize(&path)
            .await
            .map_err(|_| unavailable())?;
        if spaces_root.parent() != Some(root.as_path())
            || canonical != spaces_root.join(id.to_string())
        {
            return Err(unavailable());
        }

        self.stop_space_runtime(id).await;
        let cleanup = async {
            if self.stop_space_workers(id, true).await.is_err() {
                return Err(HostingError::RestoreIncomplete);
            }
            let current = path.join("db/neha.sqlite3");
            let legacy = path.join("db/neha-1.sqlite3");
            if !current.is_file() && !legacy.is_file() {
                return Err(HostingError::RestoreIncomplete);
            }
            crate::deployment::invalidate_restored_credentials(&path, Some(&id.to_string()))
                .await?;
            Self::remove_worker_tokens(&path).await?;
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
        Self::require_operator(operator, "only an Operator can release Space addresses")?;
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
            if let Err(error) = self.stop_space_workers(id, false).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.purge_workers_failed",
                    space = %id,
                    error = %error,
                    "an expired Space could not purge its Worker storage; its row was retained"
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

    /// Removes Worker tokens only after their Space database credentials are
    /// gone. Missing Worker state is already in the requested state.
    async fn remove_worker_tokens(path: &Path) -> Result<(), HostingError> {
        let state = path.join("state");
        match tokio::fs::symlink_metadata(&state).await {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => {
                return Err(HostingError::Message(
                    "the deleted Space Worker state is unavailable".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        let directory = state.join("workers");
        let metadata = match tokio::fs::symlink_metadata(&directory).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if !metadata.file_type().is_dir() {
            return Err(HostingError::Message(
                "the deleted Space Worker state is unavailable".to_owned(),
            ));
        }
        let mut entries = tokio::fs::read_dir(&directory).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "token")
            {
                tokio::fs::remove_file(path).await?;
            }
        }
        Ok(())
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
    async fn stop_space_runtime(&self, id: Id) {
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
            runtime.server.close();
            runtime.server.runs.shutdown().await;
            let _ = Self::park_workers(runtime).await;
        }
        let runtime = self.spaces.lock().await.remove(&id);
        if let Some(runtime) = runtime {
            runtime.server.close();
            runtime.server.runs.shutdown().await;
            let _ = Self::park_workers(&runtime).await;
        }
    }

    /// Stops every worker that belongs to one deleted Space.
    async fn stop_space_workers(&self, id: Id, keep_data: bool) -> Result<(), String> {
        let Some(config) = &self.config.worker_config else {
            return Ok(());
        };
        crate::workers::stop_space_workers(config, &id.to_string(), keep_data).await
    }

    async fn open_space(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<Arc<SpaceRuntime>, HostingError> {
        let home = Home::resolve(self.space_path(space.id))?;
        let public_url = self.space_origin(&space.address);
        let public_host = public_authority(&public_url)
            .unwrap_or_else(|| format!("{}.{}", space.address, self.config.domain));
        let worker_config = self.config.worker_config.clone().map(|config| {
            config
                .with_space(space.id.to_string())
                .with_public_host(public_host)
        });
        let server = SpaceServer::open_delegated(
            home,
            self.config.ui.clone(),
            Some(public_url),
            worker_config,
            space.id.to_string(),
            Arc::clone(self) as Arc<dyn DelegatedAuth>,
        )
        .await?;
        let server = Arc::new(server);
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
        self.sync_directory(space.id, &server).await?;
        server.catalog.clone().spawn_background();
        // Take the cursor before recovery: a Run this recovery fails must be
        // seen by the push follower too.
        let cursor = server.store.last_seq().await?;
        server.recover_interrupted_runs().await?;
        let mut tasks = Vec::new();
        tasks.push(crate::push::spawn(Arc::clone(&server), cursor));
        tasks.push(
            crate::expiry::spawn(Arc::clone(&server))
                .await
                .map_err(HostingError::Task)?,
        );
        tasks.push(
            crate::standing::spawn(Arc::clone(&server))
                .await
                .map_err(HostingError::Task)?,
        );
        if let Some(runtime) = server.worker_runtime.clone() {
            tasks.push(crate::workers::spawn(Arc::clone(&server), runtime));
        }
        server.runs.wake_all_deps(&server.run_deps());
        tasks.retain(|task| !task.is_finished());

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
                    runtime.server.close();
                    runtime.server.runs.shutdown().await;
                    return Err(StatusCode::NOT_FOUND);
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
                Err(StatusCode::INTERNAL_SERVER_ERROR)
            }
        }
    }

    /// Stops every Hosted Computer worker before a Space stops serving.
    async fn park_workers(runtime: &SpaceRuntime) -> Result<(), HostingError> {
        runtime.server.close();
        let computers: Vec<Id> = runtime
            .server
            .state
            .lock()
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

    /// Disables or restores one Space for an Operator.
    pub async fn set_space_disabled(
        self: &Arc<Self>,
        operator: &HostAccount,
        id: Id,
        disabled: bool,
    ) -> Result<HostSpace, HostingError> {
        Self::require_operator(operator, "only an Operator can administer Spaces")?;
        let lifecycle = self.restore_lifecycle_lock(id).await;
        let _lifecycle = lifecycle.lock().await;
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
            if space.status == "active" {
                {
                    let _spaces = self.spaces.lock().await;
                    if !self.store.set_space_status(id, "disabled").await? {
                        return Err(HostingError::NotFound("no such Space"));
                    }
                }
                self.stop_space_runtime(id).await;
            }
            if let Err(error) = self.stop_space_workers(id, true).await {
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
            space.status = "disabled".to_owned();
        } else {
            if space.status == "disabled" {
                if !self.store.set_space_status(id, "active").await? {
                    return Err(HostingError::NotFound("no such Space"));
                }
                let runtime = match self.open_runtime(&space.address).await {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = self.store.set_space_status(id, "disabled").await;
                        return Err(match error {
                            StatusCode::NOT_FOUND => HostingError::NotFound("no such Space"),
                            _ => HostingError::Unavailable(
                                "the Space could not be opened".to_owned(),
                            ),
                        });
                    }
                };
                if let Err(error) = self.cleanup_pending_members(id, &runtime).await {
                    let _ = self.store.set_space_status(id, "disabled").await;
                    self.stop_space_runtime(id).await;
                    return Err(HostingError::Unavailable(format!(
                        "the Space's pending Member cleanup could not finish: {error}"
                    )));
                }
                space.status = "active".to_owned();
            }
        }
        Ok(space)
    }

    /// Retries a Space a previous start reserved but never opened.
    pub(super) async fn reconcile_spaces(self: &Arc<Self>) -> Result<(), HostingError> {
        let creating = self.store.spaces_by_status("creating").await?;
        for space in creating {
            match self.open_space(&space).await {
                Ok(runtime) => {
                    self.store.activate_space(space.id).await?;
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
