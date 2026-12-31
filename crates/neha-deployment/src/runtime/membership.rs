//! Membership lifecycle: entering a Space, leaving or being removed from it,
//! and the generation-guarded cleanup of the Space-local resources a departed
//! Member leaves behind.

use std::sync::Arc;

use axum::http::StatusCode;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::time::Timestamp;
use neha_host_api::routes::EnterDestination;

#[cfg(test)]
use super::HostSpaceMember;
use super::{
    HANDOFF_TTL, HostAccount, HostError, HostSession, HostSpace, Hosting, HostingError,
    MemberCleanupLock, SpaceRuntime, SpaceStatus, control, store,
};

/// The only handoff destination a Space page understands. The URL carries a
/// closed constant, never anything built from request input.
const HANDOFF_SETTINGS_QUERY: &str = "to=settings";
/// The Space page a settings handoff lands on.
const SETTINGS_PATH: &str = "/settings/general";
/// How long the request path reuses one pending-cleanup check per Space.
const MEMBER_CLEANUP_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
/// The largest number of Spaces the pending-cleanup throttle remembers.
const MEMBER_CLEANUP_CHECK_LIMIT: usize = 4096;

/// Bounded per-Space throttle for the request-time pending Member cleanup read.
///
/// The first request after startup (or after a Space leaves service) always
/// checks the Record; later requests within the interval skip the query while
/// a background cleanup task or the maintenance retry owns the work.
#[derive(Default)]
pub(crate) struct MemberCleanupChecks {
    entries: std::collections::HashMap<Id, std::time::Instant>,
}

impl MemberCleanupChecks {
    fn due(&mut self, space_id: Id, now: std::time::Instant) -> bool {
        if self.entries.get(&space_id).is_some_and(|last| {
            now.saturating_duration_since(*last) < MEMBER_CLEANUP_CHECK_INTERVAL
        }) {
            return false;
        }
        if self.entries.len() >= MEMBER_CLEANUP_CHECK_LIMIT {
            self.entries.retain(|_, last| {
                now.saturating_duration_since(*last) < MEMBER_CLEANUP_CHECK_INTERVAL
            });
        }
        self.entries.insert(space_id, now);
        true
    }

    fn forget(&mut self, space_id: Id) {
        self.entries.remove(&space_id);
    }
}

/// The invitation facts one acceptance carries into the Space entry path.
///
/// A caller carries a landing target only when this acceptance owes that
/// grant; an existing Member accepting a plain Space invitation leaves these
/// fields empty so no landing authority is applied.
#[derive(Clone, Copy, Default)]
pub(crate) struct InvitationEntry<'a> {
    pub(crate) invitation_id: Option<Id>,
    pub(crate) landing_kind: Option<&'a str>,
    pub(crate) landing_id: Option<Id>,
    pub(crate) inviter_subject: Option<&'a str>,
}

/// Returns the validated `(kind, id)` landing pair an entry carries, if any.
fn invitation_landing(invitation: Option<InvitationEntry<'_>>) -> Option<(&'static str, Id)> {
    let entry = invitation?;
    let kind = match entry.landing_kind? {
        "board" => "board",
        "group" => "group",
        "bot" => "bot",
        _ => return None,
    };
    Some((kind, entry.landing_id?))
}

fn invitation_landing_error(error: neha_space::server::ApiError) -> HostingError {
    HostingError::Unavailable(format!(
        "the invitation landing could not be applied: {error}"
    ))
}

impl Hosting {
    /// Lets a non-Owner Member leave one Space and disposes of that Space's
    /// copy of the Member's resources. The root Account and its other Spaces
    /// stay signed in.
    pub async fn leave_space(
        self: &Arc<Self>,
        account: &HostAccount,
        id: Id,
    ) -> Result<(), HostingError> {
        // Validate before taking or creating a per-Space cleanup lock, so
        // arbitrary Space identifiers cannot grow the lock table.
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status.is_administrable())
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.owner_account_id == account.id {
            return Err(HostingError::Host(HostError::SpaceOwnerCannotLeave));
        }
        // A disabled Space has no runtime to verify the Record later, so its
        // directory must be readable now. An active Space is checked again
        // under its role lock in `depart_member`; a failed read there returns
        // `space_directory_unavailable` before any Host credential changes.
        if space.status == SpaceStatus::Disabled {
            if !self
                .cp
                .space_backend
                .directory_available(space.id)
                .await
                .unwrap_or(false)
            {
                return Err(HostingError::DirectoryUnavailable);
            }
            self.refresh_directory_for(&space).await?;
            let space = self
                .cp
                .spaces()
                .space(id)
                .await?
                .ok_or(HostingError::NotFound("no such Space"))?;
            if space.owner_account_id == account.id {
                return Err(HostingError::Host(HostError::SpaceOwnerCannotLeave));
            }
        } else if let Ok(()) = self.refresh_directory_for(&space).await {
            let space = self
                .cp
                .spaces()
                .space(id)
                .await?
                .ok_or(HostingError::NotFound("no such Space"))?;
            if space.owner_account_id == account.id {
                return Err(HostingError::Host(HostError::SpaceOwnerCannotLeave));
            }
        }
        if !self
            .cp
            .spaces()
            .space_membership_exists(id, account.id)
            .await?
        {
            return Err(HostingError::NotFound("no such Space"));
        }
        self.depart_member(id, Some(account.id), account.id, true)
            .await
    }

    /// Refreshes the Host directory for `space`, preserving a typed
    /// `OpenFailure::Refused` when an active Space's saved store cannot be
    /// opened safely instead of collapsing it to a generic store error.
    async fn refresh_directory_preserving_refusal(
        self: &Arc<Self>,
        space: &HostSpace,
    ) -> Result<(), HostingError> {
        if let Err(error) = self.refresh_directory_for(space).await {
            if space.status == SpaceStatus::Active && matches!(&error, HostingError::Store(_)) {
                match self.open_runtime_for_result(space).await {
                    Ok(_) => self.refresh_directory_for(space).await?,
                    Err(failure) => return Err(failure.into_hosting_error(|_| error)),
                }
            } else {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Removes one active Member from a Space its Owner owns. The root Account
    /// and its Memberships in every other Space stay signed in.
    pub async fn remove_space_member(
        self: &Arc<Self>,
        owner: &HostAccount,
        id: Id,
        target_id: Id,
    ) -> Result<(), HostingError> {
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status.is_administrable())
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.refresh_directory_preserving_refusal(&space).await?;
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status.is_administrable())
            .ok_or(HostingError::NotFound("no such Space"))?;
        let caller_role = self.cp.spaces().space_role(id, owner.id).await?;
        if !matches!(caller_role.as_deref(), Some("owner" | "admin")) {
            return Err(HostingError::NotFound("no such Space"));
        }
        if target_id == space.owner_account_id {
            return Err(HostingError::Forbidden("the Space Owner cannot be removed"));
        }
        if caller_role.as_deref() == Some("admin")
            && self.cp.spaces().space_role(id, target_id).await?.as_deref() != Some("member")
        {
            return Err(HostingError::Forbidden("an Admin removes only a Member"));
        }
        self.depart_member(id, Some(owner.id), target_id, false)
            .await
    }

    /// Counts what a Member's own Leave would dispose.
    pub(crate) async fn leave_impact(
        self: &Arc<Self>,
        account: &HostAccount,
        id: Id,
    ) -> Result<neha_space::space_backend::DepartureImpact, HostingError> {
        self.departure_impact(id, account.id, account.id, true)
            .await
    }

    /// Counts what removing one Member would dispose, for the Space Owner.
    pub(crate) async fn remove_impact(
        self: &Arc<Self>,
        owner: &HostAccount,
        id: Id,
        target_id: Id,
    ) -> Result<neha_space::space_backend::DepartureImpact, HostingError> {
        self.departure_impact(id, owner.id, target_id, false).await
    }

    async fn departure_impact(
        self: &Arc<Self>,
        id: Id,
        caller: Id,
        target_id: Id,
        self_leave: bool,
    ) -> Result<neha_space::space_backend::DepartureImpact, HostingError> {
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status == SpaceStatus::Active)
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.refresh_directory_preserving_refusal(&space).await?;
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if self_leave {
            if target_id != caller {
                return Err(HostingError::Forbidden("leave previews are self-only"));
            }
            if space.owner_account_id == caller {
                return Err(HostingError::Host(HostError::SpaceOwnerCannotLeave));
            }
            if !self.cp.spaces().space_member_active(id, target_id).await? {
                return Err(HostingError::NotFound("no such Space"));
            }
        } else {
            if !matches!(
                self.cp.spaces().space_role(id, caller).await?.as_deref(),
                Some("owner" | "admin")
            ) {
                return Err(HostingError::NotFound("no such Space"));
            }
            if target_id == space.owner_account_id {
                return Err(HostingError::Forbidden("the Space Owner cannot be removed"));
            }
            if self.cp.spaces().space_role(id, caller).await?.as_deref() == Some("admin")
                && self.cp.spaces().space_role(id, target_id).await?.as_deref() != Some("member")
            {
                return Err(HostingError::Forbidden("an Admin removes only a Member"));
            }
            if !self.cp.spaces().space_member_present(id, target_id).await? {
                return Err(HostingError::NotFound("no such Member"));
            }
        }
        let subject = self.cp.subject(id, target_id);
        #[cfg(feature = "postgres")]
        let use_backend = !self.placement.hosts_spaces()
            || (self.placement.is_cluster()
                && !matches!(self.owner(id).await?, super::control::Owner::Local { .. }));
        #[cfg(not(feature = "postgres"))]
        let use_backend = !self.placement.hosts_spaces();
        if use_backend {
            return self
                .cp
                .space_backend
                .departure_impact(id, &subject)
                .await
                .map_err(|error| {
                    HostingError::Unavailable(format!("the Space impact is unavailable: {error}"))
                });
        }
        let runtime = self
            .open_runtime_for_result(&space)
            .await
            .map_err(|failure| {
                failure.into_hosting_error(|_| {
                    HostingError::Unavailable("the Space is unavailable".to_owned())
                })
            })?;
        let Some(local) = runtime
            .server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
            .await
            .map_err(HostingError::Identity)?
        else {
            return Ok(neha_space::space_backend::DepartureImpact::default());
        };
        runtime
            .server
            .departure_impact(local.id)
            .await
            .map_err(|_| HostingError::Unavailable("the Space is unavailable".to_owned()))
    }

    /// Returns the active Members of a Space, but only to its Owner or Admin.
    #[cfg(test)]
    pub async fn space_members(
        &self,
        owner: &HostAccount,
        id: Id,
    ) -> Result<Vec<HostSpaceMember>, HostingError> {
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status.is_administrable())
            .ok_or(HostingError::NotFound("no such Space"))?;
        self.sync_space(&space).await?;
        if !matches!(
            self.cp.spaces().space_role(id, owner.id).await?.as_deref(),
            Some("owner" | "admin")
        ) {
            return Err(HostingError::NotFound("no such Space"));
        }
        self.cp.spaces().space_members(id).await.map_err(Into::into)
    }

    /// Returns the lifecycle lock for one Membership, dropping entries no
    /// caller holds so arbitrary identifiers cannot grow the table.
    async fn member_lifecycle_lock(&self, space_id: Id, account_id: Id) -> MemberCleanupLock {
        let mut locks = self.member_cleanups.lock().await;
        if let Some(lock) = locks
            .get(&(space_id, account_id))
            .and_then(std::sync::Weak::upgrade)
        {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert((space_id, account_id), Arc::downgrade(&lock));
        lock
    }

    /// Resolves a Host Account to this Space's local Account without trusting
    /// the Host directory's role cache.
    async fn delegated_local(
        &self,
        runtime: &SpaceRuntime,
        space_id: Id,
        account: Id,
    ) -> Result<Option<Id>, HostingError> {
        let subject = self.cp.subject(space_id, account);
        runtime
            .server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
            .await
            .map(|account| account.map(|account| account.id))
            .map_err(HostingError::Identity)
    }

    /// Commits one Membership departure, then disposes of its Space-local
    /// resources. Self-leave and Owner removal differ only in authorization and
    /// repeat semantics; both use the same lifecycle lock and cleanup retry.
    async fn depart_member(
        self: &Arc<Self>,
        space_id: Id,
        caller_id: Option<Id>,
        target_id: Id,
        self_leave: bool,
    ) -> Result<(), HostingError> {
        // Lock order is Space lifecycle, then Membership. Restore holds the
        // lifecycle lock and may wait for a pending cleanup's Membership lock;
        // taking the Membership lock first here would deadlock that pair.
        let lifecycle = self.restore_lifecycle_lock(space_id).await;
        let _lifecycle = lifecycle.lock().await;
        // The Space lifecycle lock lives on the dedicated directory lock pool.
        // Keep it upgradeable so the offline branch adds the transfer and
        // directory locks to the same transaction instead of opening a second
        // connection from that pool while the first one is held.
        let mut space_change = Some(self.cp.spaces().lock_lifecycle(space_id).await?);
        let cleanup_lock = self.member_lifecycle_lock(space_id, target_id).await;
        let _cleanup = cleanup_lock.lock().await;
        let space = self
            .cp
            .spaces()
            .space(space_id)
            .await?
            .filter(|space| space.deleted_at.is_none() && space.status.is_administrable())
            .ok_or(HostingError::NotFound("no such Space"))?;
        // Transfer and role changes take the Space role lock. Take the same
        // lock across the host commit so a Member cannot become Owner between
        // the host check and `UserTransferred`, or be removed after becoming
        // the only Owner.
        let leave = if space.status == SpaceStatus::Active && !self.placement.is_cluster() {
            let runtime = self
                .open_runtime_for_result(&space)
                .await
                .map_err(|failure| {
                    failure.into_hosting_error(|_| HostingError::DirectoryUnavailable)
                })?;
            let server = Arc::clone(&runtime.server);
            server
                .with_roles_lock(async {
                    let target_local = self.delegated_local(&runtime, space_id, target_id).await?;
                    let caller_local = match caller_id {
                        Some(caller) => Some(
                            self.delegated_local(&runtime, space_id, caller)
                                .await?
                                .ok_or(HostingError::Forbidden(
                                    "only a Space Member can remove another Member",
                                ))?,
                        ),
                        None => target_local,
                    };
                    let (target_owns, caller_role, target_role) = {
                        let state = server.state.read().map_err(|_| {
                            HostingError::Unavailable("the Space state is locked".to_owned())
                        })?;
                        let target_role =
                            target_local.and_then(|id| state.users.get(&id).map(|user| user.role));
                        (
                            target_role.is_some_and(|role| role.owns()),
                            caller_local.and_then(|id| state.users.get(&id).map(|user| user.role)),
                            target_role,
                        )
                    };
                    if target_owns {
                        return Err(if self_leave {
                            HostingError::Host(HostError::SpaceOwnerCannotLeave)
                        } else {
                            HostingError::Forbidden("the Space Owner cannot be removed")
                        });
                    }
                    if !self_leave {
                        match caller_role {
                            Some(neha::role::Role::Owner) => {}
                            Some(neha::role::Role::Admin)
                                if target_role
                                    .is_some_and(|role| role == neha::role::Role::Member) => {}
                            _ => {
                                return Err(HostingError::Forbidden(
                                    "an Admin removes only a Member",
                                ));
                            }
                        }
                    }
                    if self_leave {
                        Ok(self.cp.spaces().leave_space(space_id, target_id).await?)
                    } else {
                        Ok(self
                            .cp
                            .spaces()
                            .remove_space_member(space_id, target_id)
                            .await?)
                    }
                })
                .await?
        } else {
            // A Space may have frozen after the caller read `active`, or we
            // are in Cluster mode where the Space runtime may live on another
            // Pod. Hold the per-Space transfer lock + directory lock across
            // the offline Record read, post-lock Owner/caller/target role
            // verification, and `depart_space_member_in` commit so a concurrent
            // `UserTransfer` or role change cannot interleave.
            if !self
                .cp
                .space_backend
                .directory_available(space_id)
                .await
                .unwrap_or(false)
            {
                return Err(HostingError::DirectoryUnavailable);
            }
            let transfer_serial = self.transfer_lock(space_id).await;
            let _transfer_serial = transfer_serial.lock().await;
            let dir_serial = self.directory_sync_lock(space_id).await;
            let _dir_serial = dir_serial.lock().await;
            let directory_lock = space_change
                .take()
                .expect("the Space lifecycle lock is held")
                .upgrade_to_transfer_and_directory_lock(space_id)
                .await?;
            let Some((owner, directory, roster_seq)) =
                self.cp.read_and_resolve_offline_directory(&space).await?
            else {
                return Err(HostingError::DirectoryUnavailable);
            };
            let outcome = self
                .cp
                .spaces()
                .sync_and_depart_space_member_locked(
                    directory_lock,
                    space_id,
                    owner,
                    &directory,
                    self.cp.directory_operator_owner(owner),
                    roster_seq,
                    caller_id,
                    target_id,
                    self_leave,
                )
                .await?;
            self.clear_directory_sync_pending(space_id);
            let leave = match outcome {
                store::DepartLockedOutcome::Departed(leave) => leave,
                store::DepartLockedOutcome::TargetIsOwner => {
                    return Err(if self_leave {
                        HostingError::Host(HostError::SpaceOwnerCannotLeave)
                    } else {
                        HostingError::Forbidden("the Space Owner cannot be removed")
                    });
                }
                store::DepartLockedOutcome::CallerNotAuthorized => {
                    return Err(HostingError::Forbidden(
                        "only the Space Owner or an Admin can remove a Member",
                    ));
                }
                store::DepartLockedOutcome::AdminCannotRemoveRole => {
                    return Err(HostingError::Forbidden("an Admin removes only a Member"));
                }
            };
            // The departure committed and released the directory transaction;
            // hold the Space lifecycle lock again for the pending cleanup.
            space_change = Some(self.cp.spaces().lock_lifecycle(space_id).await?);
            leave
        };
        // Keep the Space lifecycle lock held through the cleanup below.
        let _space_change = space_change;
        if leave.cleaned {
            return Ok(());
        }
        if self.placement.is_cluster() {
            if leave.space.status == SpaceStatus::Disabled {
                return Err(departure_cleanup_pending(self_leave));
            }
            return match self
                .deliver_control(control::ControlRequest::MemberCleanup {
                    space_id,
                    account_id: target_id,
                    generation: leave.generation,
                })
                .await
            {
                Ok(control::ControlDelivery::Completed) => Ok(()),
                Ok(control::ControlDelivery::Cold) => Err(departure_cleanup_pending(self_leave)),
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.member_cleanup_control_failed",
                        space = %space_id,
                        account = %target_id,
                        error = %error,
                        "the Member departed; Owner cleanup will be retried"
                    );
                    Err(departure_cleanup_pending(self_leave))
                }
            };
        }
        // A frozen Space must not start Workers, Automation, or Run
        // recovery just to dispose of a Member. Its host credentials are
        // already gone; the Space-side cleanup stays pending until restore.
        if leave.space.status == SpaceStatus::Disabled {
            return Err(departure_cleanup_pending(self_leave));
        }
        let runtime = match self.open_runtime_for(&leave.space).await {
            Ok(runtime) => runtime,
            Err(error) => {
                let event = if self_leave {
                    "hosting.space.leave_cleanup_pending"
                } else {
                    "hosting.space.remove_cleanup_pending"
                };
                tracing::warn!(
                    target: "neha::hosting",
                    event,
                    space = %space_id,
                    account = %target_id,
                    error = %error,
                    "the Member departed; Space cleanup will be retried"
                );
                return Err(departure_cleanup_pending(self_leave));
            }
        };
        if let Err(error) = self
            .cleanup_space_member(space_id, target_id, leave.generation, &runtime)
            .await
        {
            let event = if self_leave {
                "hosting.space.leave_cleanup_pending"
            } else {
                "hosting.space.remove_cleanup_pending"
            };
            tracing::warn!(
                target: "neha::hosting",
                event,
                space = %space_id,
                account = %target_id,
                error = %error,
                "the Member left; Space cleanup will be retried"
            );
            return Err(departure_cleanup_pending(self_leave));
        }
        Ok(())
    }

    /// Disposes of one left Membership in an already-open Space.
    pub(super) async fn cleanup_space_member(
        &self,
        space_id: Id,
        account_id: Id,
        generation: i64,
        runtime: &Arc<SpaceRuntime>,
    ) -> Result<(), HostingError> {
        // A delayed retry must never clean up a newer Membership created
        // after this generation finished or was replaced by a re-invitation.
        if self
            .cp
            .spaces()
            .pending_member_cleanup_generation(space_id, account_id)
            .await?
            != Some(generation)
        {
            return Ok(());
        }
        // A departing Member keeps no channel credential in the Space; the
        // revocation must succeed before the cleanup is marked complete, or a
        // retry would never revisit the live credential.
        self.disable_user_channels(space_id, account_id).await?;
        let subject = self.cp.subject(space_id, account_id);
        let local = runtime
            .server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
            .await
            .map_err(HostingError::Identity)?;
        if let Some(local) = local {
            let push_pending = runtime
                .server
                .end_delegated_sessions(local.id)
                .await
                .map_err(|error| HostingError::Unavailable(error.to_string()))?;
            runtime
                .server
                .remove_delegated_member(&subject, generation)
                .await
                .map_err(|error| HostingError::Unavailable(error.to_string()))?;
            if push_pending {
                return Err(HostingError::CleanupPending);
            }
        }
        self.cp
            .spaces()
            .complete_space_member_cleanup(space_id, account_id)
            .await?;
        Ok(())
    }

    /// Finishes the self-leaves that committed while a Space was disabled.
    pub(super) async fn cleanup_pending_members(
        self: &Arc<Self>,
        space_id: Id,
        runtime: &Arc<SpaceRuntime>,
    ) -> Result<(), HostingError> {
        let mut failure = None;
        for (account_id, generation) in self
            .cp
            .spaces()
            .pending_space_member_cleanups(space_id)
            .await?
        {
            let cleanup_lock = self.member_lifecycle_lock(space_id, account_id).await;
            let _cleanup = cleanup_lock.lock().await;
            if let Err(error) = self
                .cleanup_space_member(space_id, account_id, generation, runtime)
                .await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.member_cleanup_retry_failed",
                    space = %space_id,
                    account = %account_id,
                    error = %error,
                    "a Member cleanup is still pending; other cleanups continue"
                );
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Retries every Space-side Member cleanup that previously failed.
    pub(crate) async fn retry_pending_member_cleanups(
        self: &Arc<Self>,
    ) -> Result<(), HostingError> {
        for space_id in self
            .cp
            .spaces()
            .spaces_with_pending_member_cleanups()
            .await?
        {
            let Some(space) = self.cp.spaces().space(space_id).await? else {
                continue;
            };
            // Another compute pool's Member cleanup belongs to that pool's
            // Supervisor and open runtimes; this Pod must not drive it.
            if space.status != SpaceStatus::Active
                || space.deleted_at.is_some()
                || space.compute_pool != self.compute_pool
            {
                continue;
            }
            if self.placement.is_cluster() {
                for (account_id, generation) in self
                    .cp
                    .spaces()
                    .pending_space_member_cleanups(space_id)
                    .await?
                {
                    if let Err(error) = self
                        .deliver_control(control::ControlRequest::MemberCleanup {
                            space_id,
                            account_id,
                            generation,
                        })
                        .await
                    {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.space.member_cleanup_retry_failed",
                            space = %space_id,
                            account = %account_id,
                            error = %error,
                            "the Member cleanup is still pending"
                        );
                    }
                }
                continue;
            }
            let runtime = match self.open_runtime_for(&space).await {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.member_cleanup_retry_failed",
                        space = %space_id,
                        error = %error,
                        "a Member cleanup is still pending"
                    );
                    continue;
                }
            };
            if let Err(error) = self.cleanup_pending_members(space_id, &runtime).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.member_cleanup_retry_failed",
                    space = %space_id,
                    error = %error,
                    "a Member cleanup is still pending"
                );
            }
        }
        Ok(())
    }

    /// Provisions one invited Member in a Cluster Space.
    ///
    /// Without PostgreSQL a Deployment cannot run Cluster Spaces, so the first
    /// attempt is the whole operation; with PostgreSQL a cold Owner is woken
    /// and the idempotent provision is retried while it opens the Space.
    async fn provision_cluster_member(
        self: &Arc<Self>,
        space_id: Id,
        account_id: Id,
        display_name: &str,
        invitation: Option<InvitationEntry<'_>>,
    ) -> Result<control::ControlDelivery, HostingError> {
        // The whole cold-Owner wait, including the first attempt and every
        // wake/provision call under it, is one bounded deadline below the
        // Gateway's response timeout.
        let deadline = tokio::time::Instant::now() + self.member_provision_wait();
        let provision = match tokio::time::timeout_at(
            deadline,
            self.deliver_member_provision_once(space_id, account_id, display_name, invitation),
        )
        .await
        {
            Ok(provision) => provision,
            Err(_) => Err(HostingError::Unavailable(
                "the Space Owner is still opening".to_owned(),
            )),
        };
        self.retry_cluster_member_provision(
            provision,
            deadline,
            space_id,
            account_id,
            display_name,
            invitation,
        )
        .await
    }

    /// Retries one Cluster Member provision while a cold Owner opens.
    ///
    /// The Gateway wake can time out while the Owner Pod is still opening the
    /// Space, so the idempotent provision is retried for a bounded while
    /// instead of surfacing a transient pending state immediately. A still-cold
    /// Owner is woken again when the first wake did not stick.
    async fn retry_cluster_member_provision(
        self: &Arc<Self>,
        mut provision: Result<control::ControlDelivery, HostingError>,
        deadline: tokio::time::Instant,
        space_id: Id,
        account_id: Id,
        display_name: &str,
        invitation: Option<InvitationEntry<'_>>,
    ) -> Result<control::ControlDelivery, HostingError> {
        if !crate::runtime::cluster::available() {
            return provision;
        }
        if matches!(
            provision,
            Ok(control::ControlDelivery::Completed) | Err(HostingError::SpaceNameTaken)
        ) {
            return provision;
        }
        // A stateless Host with no Gateway cannot wake or open a cold Space,
        // so retrying the idempotent provision cannot change the answer.
        if !self.placement.hosts_spaces() && self.gateway_url().is_none() {
            return provision;
        }
        let mut next_wake = tokio::time::Instant::now();
        loop {
            if !matches!(
                provision,
                Ok(control::ControlDelivery::Cold)
                    | Err(HostingError::Unavailable(_))
                    | Err(HostingError::OwnerMoved)
            ) {
                return provision;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return provision;
            }
            let wake_due =
                matches!(provision, Ok(control::ControlDelivery::Cold)) && now >= next_wake;
            let step = async {
                if wake_due {
                    match self.wake_space(space_id).await {
                        Ok(()) => {}
                        // A Gateway network failure or transient status while
                        // the Owner is opening is retried; the overall deadline
                        // bounds the attempts.
                        Err(HostingError::Message(error)) => {
                            tracing::warn!(
                                target: "neha::hosting",
                                event = "hosting.space.member_provision_wake_failed",
                                space = %space_id,
                                error = %error,
                                "waking the Space Owner failed; the provision will be retried"
                            );
                        }
                        // Deterministic wake refusals, missing pools, and owner
                        // state cannot be fixed by retrying the provision.
                        Err(error) => return Err(error),
                    }
                    next_wake = tokio::time::Instant::now() + self.member_provision_rewake;
                }
                tokio::time::sleep(self.member_provision_retry).await;
                Ok(self
                    .deliver_member_provision_once(space_id, account_id, display_name, invitation)
                    .await)
            };
            match tokio::time::timeout_at(deadline, step).await {
                Ok(Ok(updated)) => {
                    provision = updated;
                    if matches!(
                        provision,
                        Ok(control::ControlDelivery::Completed) | Err(HostingError::SpaceNameTaken)
                    ) {
                        return provision;
                    }
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => return provision,
            }
        }
    }

    async fn provision_cluster_member_or_pending(
        self: &Arc<Self>,
        space_id: Id,
        account_id: Id,
        display_name: &str,
        invitation: Option<InvitationEntry<'_>>,
    ) -> Result<(), HostingError> {
        let provision = self
            .provision_cluster_member(space_id, account_id, display_name, invitation)
            .await;
        match provision {
            Ok(control::ControlDelivery::Completed) => Ok(()),
            Ok(control::ControlDelivery::Cold) => Err(HostingError::MemberProvisionPending),
            Err(HostingError::SpaceNameTaken) => Err(HostingError::SpaceNameTaken),
            // The Owner is still opening or moving: the documented
            // retryable answer. A deterministic failure is surfaced
            // instead of being reported as a pending Owner.
            Err(HostingError::Unavailable(_) | HostingError::OwnerMoved) => {
                Err(HostingError::MemberProvisionPending)
            }
            Err(error) => Err(error),
        }
    }

    /// Makes a one-time handoff URL for one Space.
    pub async fn enter_space(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        id: Id,
    ) -> Result<String, HostingError> {
        self.enter_space_named(account, session, id, None).await
    }

    /// Enters a Space, optionally with the local name the caller chose.
    pub async fn enter_space_named(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        id: Id,
        local_name: Option<&str>,
    ) -> Result<String, HostingError> {
        self.enter_space_to(
            account,
            session,
            id,
            local_name,
            EnterDestination::Space,
            None,
        )
        .await
    }

    /// Enters a Space through an accepted invitation, carrying its landing
    /// target and inviter so the target authority can be granted once the
    /// Membership is provisioned.
    #[allow(clippy::too_many_arguments)]
    pub async fn enter_space_from_invitation(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        id: Id,
        local_name: Option<&str>,
        invitation_id: Option<Id>,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        inviter_subject: Option<&str>,
    ) -> Result<String, HostingError> {
        let invitation = (invitation_id.is_some()
            || landing_kind.is_some()
            || landing_id.is_some()
            || inviter_subject.is_some())
        .then_some(InvitationEntry {
            invitation_id,
            landing_kind,
            landing_id,
            inviter_subject,
        });
        self.enter_space_to(
            account,
            session,
            id,
            local_name,
            EnterDestination::Space,
            invitation,
        )
        .await
    }

    /// Enters a Space, landing the browser on the page the caller chose once
    /// the Space has signed it in.
    pub(crate) async fn enter_space_to(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        id: Id,
        local_name: Option<&str>,
        destination: EnterDestination,
        invitation: Option<InvitationEntry<'_>>,
    ) -> Result<String, HostingError> {
        let local_name = match local_name.map(str::trim) {
            Some(name)
                if name.is_empty()
                    || name.chars().count() > neha_space::identity::MAX_DISPLAY_NAME_CHARS =>
            {
                return Err(HostingError::Host(HostError::InvalidDisplayName));
            }
            name => name,
        };
        let space = self
            .cp
            .spaces()
            .space(id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.deleted_at.is_some() || space.status != SpaceStatus::Active {
            return Err(HostingError::NotFound("no such Space"));
        }
        let lifecycle_lock = self.member_lifecycle_lock(space.id, account.id).await;
        let _lifecycle = lifecycle_lock.lock().await;
        if !self
            .cp
            .spaces()
            .space_membership_exists(space.id, account.id)
            .await?
        {
            return Err(HostingError::NotFound("no such Space"));
        }
        // Refresh cached role for this Space only when its runtime is open
        // locally or we are on Cluster where cold provisioning already wrote
        // the Owner to the Record.
        let local_runtime = self.spaces.read().await.get(&space.id).cloned();
        if let Some(runtime) = local_runtime {
            self.sync_directory(&space, &runtime.server).await?;
        } else if self.placement.is_cluster() {
            self.sync_space(&space).await?;
        }
        // Leave uses the same lifecycle lock. Recheck after the potentially
        // slow open so provisioning can never cross a committed leave.
        let Some(role) = self
            .cp
            .spaces()
            .space_membership(space.id, account.id)
            .await?
        else {
            return Err(HostingError::NotFound("no such Space"));
        };
        let display_name = local_name.unwrap_or(account.display_name.as_str());
        let landing = invitation_landing(invitation);
        if self.placement.is_cluster() {
            let local_runtime = self.spaces.read().await.get(&space.id).cloned();
            if role != "owner" {
                if let Some(runtime) = local_runtime {
                    self.ensure_cluster_identity(space.id, account.id, display_name)
                        .await?;
                    if let (Some(entry), Some((kind, landing_id))) = (invitation, landing)
                        && let (Some(invitation_id), Some(inviter_subject)) =
                            (entry.invitation_id, entry.inviter_subject)
                    {
                        let invitee_subject = self.cp.subject(space.id, account.id);
                        runtime
                            .server
                            .apply_invitation_landing(
                                invitation_id,
                                inviter_subject,
                                &invitee_subject,
                                kind,
                                landing_id,
                            )
                            .await
                            .map_err(invitation_landing_error)?;
                    }
                } else {
                    self.provision_cluster_member_or_pending(
                        space.id,
                        account.id,
                        display_name,
                        invitation,
                    )
                    .await?;
                }
            } else if let (Some(entry), Some((kind, landing_id))) = (invitation, landing)
                && let (Some(invitation_id), Some(inviter_subject)) =
                    (entry.invitation_id, entry.inviter_subject)
            {
                if let Some(runtime) = local_runtime {
                    let invitee_subject = self.cp.subject(space.id, account.id);
                    runtime
                        .server
                        .apply_invitation_landing(
                            invitation_id,
                            inviter_subject,
                            &invitee_subject,
                            kind,
                            landing_id,
                        )
                        .await
                        .map_err(invitation_landing_error)?;
                } else {
                    self.provision_cluster_member_or_pending(
                        space.id,
                        account.id,
                        display_name,
                        invitation,
                    )
                    .await?;
                }
            }
        } else {
            let runtime = self.space_for_result(&space).await.map_err(|failure| {
                failure.into_hosting_error(|status| {
                    if status == StatusCode::NOT_FOUND {
                        HostingError::NotFound("no such Space")
                    } else {
                        HostingError::Unavailable("the Space could not be opened".to_owned())
                    }
                })
            })?;
            if role == "owner" {
                runtime
                    .server
                    .provision_delegated_owner(&self.cp.subject(space.id, account.id), display_name)
                    .await
                    .map_err(|error| HostingError::Message(error.to_string()))?;
            } else {
                self.provision_space_member(&runtime, space.id, account.id, display_name)
                    .await?;
            }
            if let (Some(entry), Some((kind, landing_id))) = (invitation, landing)
                && let (Some(invitation_id), Some(inviter_subject)) =
                    (entry.invitation_id, entry.inviter_subject)
            {
                let invitee_subject = self.cp.subject(space.id, account.id);
                runtime
                    .server
                    .apply_invitation_landing(
                        invitation_id,
                        inviter_subject,
                        &invitee_subject,
                        kind,
                        landing_id,
                    )
                    .await
                    .map_err(invitation_landing_error)?;
            }
        }
        if matches!(
            self.cp.policy.address_mode,
            neha_space::config::AddressMode::SingleOrigin { .. }
        ) {
            let origin = self.cp.shared_space_origin_of(&space);
            let origin = origin.trim_end_matches('/');
            return Ok(match destination {
                EnterDestination::Space => match landing {
                    Some((kind, landing_id)) => {
                        format!("{origin}/?landing={kind}%3A{landing_id}")
                    }
                    None => origin.to_owned(),
                },
                EnterDestination::Settings => format!("{origin}{SETTINGS_PATH}"),
            });
        }
        let code = store::random_token();
        let hash = store::hash_token(&code);
        let expires = Timestamp::now().as_microseconds()
            + i64::try_from(HANDOFF_TTL.as_micros()).unwrap_or(120_000_000);
        self.cp
            .sessions()
            .create_handoff(&hash, id, account.id, session.id, expires)
            .await?;

        let origin = self.cp.shared_space_origin_of(&space);
        let origin = origin.trim_end_matches('/');
        let landing_query = landing
            .map(|(kind, landing_id)| format!("&landing={kind}%3A{landing_id}"))
            .unwrap_or_default();
        Ok(match destination {
            // The default stays one `code` parameter, so a Space Pod that
            // predates the destination field never sees a URL it cannot read.
            EnterDestination::Space => {
                format!("{origin}/__auth?code={code}{landing_query}")
            }
            EnterDestination::Settings => {
                format!("{origin}/__auth?code={code}&{HANDOFF_SETTINGS_QUERY}{landing_query}")
            }
        })
    }

    /// Creates the local Member for one host Account, translating the only
    /// expected conflict into an actionable name-taken refusal.
    async fn provision_space_member(
        &self,
        runtime: &SpaceRuntime,
        space_id: Id,
        account_id: Id,
        display_name: &str,
    ) -> Result<(), HostingError> {
        runtime
            .server
            .provision_delegated_member(&self.cp.subject(space_id, account_id), display_name)
            .await
            .map(|_| ())
            .map_err(|error| {
                if error.code() == ErrorCode::Conflict {
                    HostingError::SpaceNameTaken
                } else {
                    HostingError::Unavailable(format!(
                        "the Space member could not be provisioned: {error}"
                    ))
                }
            })
    }

    /// Control messages and handoffs don't carry a live Membership proof.
    pub(super) async fn ensure_cluster_identity(
        &self,
        space_id: Id,
        account_id: Id,
        display_name: &str,
    ) -> Result<(), HostingError> {
        if !self
            .cp
            .accounts()
            .account(account_id)
            .await?
            .is_some_and(|account| account.status == "active")
        {
            return Err(HostingError::NotFound("no such Account"));
        }
        let role = self
            .cp
            .spaces()
            .space_membership(space_id, account_id)
            .await?
            .ok_or(HostingError::NotFound("no such Member"))?;
        self.provision_cluster_identity(space_id, account_id, display_name, &role)
            .await
    }

    /// Repairs the Space-local identity for an already-admitted Host Member.
    pub(super) async fn provision_cluster_identity(
        &self,
        space_id: Id,
        account_id: Id,
        display_name: &str,
        role: &str,
    ) -> Result<(), HostingError> {
        let runtime = self
            .spaces
            .read()
            .await
            .get(&space_id)
            .cloned()
            .ok_or_else(|| {
                HostingError::Unavailable("the Space Owner has no open runtime".to_owned())
            })?;
        let subject = self.cp.subject(space_id, account_id);
        // A departed Member keeps the identity row, not the roster entry.
        // Only a completed join can bypass serialized role and join repair.
        if let Some(local) = runtime
            .server
            .identity
            .delegated_account(neha_space::server::DELEGATED_ISSUER, &subject)
            .await
            .map_err(HostingError::Identity)?
            && runtime
                .server
                .state
                .read()
                .map_err(|_| HostingError::Unavailable("the Space state is locked".to_owned()))?
                .users
                .contains_key(&local.id)
        {
            return Ok(());
        }
        if role == "owner" {
            runtime
                .server
                .provision_delegated_owner(&subject, display_name)
                .await
                .map_err(|error| HostingError::Message(error.to_string()))?;
        } else {
            self.provision_space_member(&runtime, space_id, account_id, display_name)
                .await?;
        }
        Ok(())
    }

    /// Starts one background cleanup pass without making a request wait for a
    /// Supervisor or another slow external resource.
    pub(super) async fn start_pending_member_cleanup(
        self: &Arc<Self>,
        space_id: Id,
        runtime: Arc<SpaceRuntime>,
    ) {
        {
            let mut tasks = self
                .member_cleanup_tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !tasks.insert(space_id) {
                return;
            }
        }
        let guard = MemberCleanupTaskGuard {
            hosting: Arc::clone(self),
            space_id,
        };
        let hosting = Arc::clone(self);
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(error) = hosting.cleanup_pending_members(space_id, &runtime).await {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.member_cleanup_retry_failed",
                    space = %space_id,
                    error = %error,
                    "pending Member cleanup will be retried without blocking requests"
                );
            }
        });
    }

    /// Returns whether this request should run the pending Member cleanup
    /// check. The first request after startup or after the Space leaves
    /// service always checks; later requests within the interval skip it.
    pub(super) fn member_cleanup_check_due(&self, space_id: Id) -> bool {
        self.member_cleanup_checks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .due(space_id, std::time::Instant::now())
    }

    /// Forgets one Space's throttle entry when its runtime leaves service, so
    /// the next open checks for a cleanup that committed while it was closed.
    pub(super) fn forget_member_cleanup_check(&self, space_id: Id) {
        self.member_cleanup_checks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .forget(space_id);
    }
}

struct MemberCleanupTaskGuard {
    hosting: Arc<Hosting>,
    space_id: Id,
}

impl Drop for MemberCleanupTaskGuard {
    fn drop(&mut self) {
        self.hosting
            .member_cleanup_tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.space_id);
    }
}

fn departure_cleanup_pending(self_leave: bool) -> HostingError {
    if self_leave {
        HostingError::CleanupPending
    } else {
        HostingError::MemberRemovalCleanupPending
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use neha::role::Role;
    use tempfile::tempdir;

    use super::*;
    use neha_host::Config;
    use neha_space::config::Storage;
    use neha_space::space_backend::{OfflineDirectory, SpaceBackend, SpaceBackendError};

    struct RemoteSpaceBackend {
        directory: OfflineDirectory,
    }

    impl SpaceBackend for RemoteSpaceBackend {
        fn directory_available(
            &self,
            _space_id: Id,
        ) -> futures_util::future::BoxFuture<'static, Result<bool, SpaceBackendError>> {
            Box::pin(async { Ok(true) })
        }

        fn read_directory(
            &self,
            _space_id: Id,
        ) -> futures_util::future::BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>>
        {
            let directory = self.directory.clone();
            Box::pin(async move { Ok(directory) })
        }

        fn departure_impact(
            &self,
            _space_id: Id,
            _subject: &str,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<neha_space::space_backend::DepartureImpact, SpaceBackendError>,
        > {
            Box::pin(async { Ok(neha_space::space_backend::DepartureImpact::default()) })
        }

        fn prepare_restore(
            &self,
            _space_id: Id,
        ) -> futures_util::future::BoxFuture<'static, Result<u64, SpaceBackendError>> {
            Box::pin(async { Ok(0) })
        }
    }

    #[tokio::test]
    async fn disabled_space_departures_use_the_backend_without_a_local_directory() {
        let directory = tempdir().unwrap();
        let store = neha_host::store::HostStore::open_fast_for_test(directory.path())
            .await
            .unwrap();
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", true, 4)
            .await
            .unwrap();
        let leaving = store
            .create_account("leaving@example.com", "Leaving", "hash", false, 1)
            .await
            .unwrap();
        let removed = store
            .create_account("removed@example.com", "Removed", "hash", false, 1)
            .await
            .unwrap();
        let space = store
            .reserve_space(Id::new(), "remote", "Remote", owner.id, 4, None)
            .await
            .unwrap();
        store.activate_space(space.id).await.unwrap();
        store
            .ensure_space_member(space.id, leaving.id, "member")
            .await
            .unwrap();
        store
            .ensure_space_member(space.id, removed.id, "member")
            .await
            .unwrap();
        store
            .set_space_status(space.id, SpaceStatus::Disabled)
            .await
            .unwrap();

        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.test".to_owned(),
                origin: "https://neha.test".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        let owner_local = Id::new();
        let leaving_local = Id::new();
        let removed_local = Id::new();
        let directory = OfflineDirectory {
            roles: vec![
                (owner_local, Role::Owner),
                (leaving_local, Role::Member),
                (removed_local, Role::Member),
            ],
            accounts: HashMap::from([
                (hosting.cp.subject(space.id, owner.id), owner_local),
                (hosting.cp.subject(space.id, leaving.id), leaving_local),
                (hosting.cp.subject(space.id, removed.id), removed_local),
            ]),
            roster_seq: None,
        };
        let mut hosting = hosting;
        crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
            cp.space_backend = Arc::new(RemoteSpaceBackend { directory });
        });
        assert!(!hosting.space_path(space.id).exists());

        assert!(matches!(
            hosting.leave_space(&leaving, space.id).await,
            Err(HostingError::CleanupPending)
        ));
        assert!(matches!(
            hosting
                .remove_space_member(&owner, space.id, removed.id)
                .await,
            Err(HostingError::MemberRemovalCleanupPending)
        ));
        assert!(
            !hosting
                .cp
                .store()
                .space_member_active(space.id, leaving.id)
                .await
                .unwrap()
        );
        assert!(
            !hosting
                .cp
                .store()
                .space_member_active(space.id, removed.id)
                .await
                .unwrap()
        );
        assert_eq!(
            hosting
                .cp
                .store()
                .pending_space_member_cleanups(space.id)
                .await
                .unwrap()
                .len(),
            2
        );
        assert!(!hosting.space_path(space.id).exists());
    }

    struct SequenceSpaceBackend {
        directories: std::sync::Mutex<std::collections::VecDeque<OfflineDirectory>>,
    }

    impl SpaceBackend for SequenceSpaceBackend {
        fn directory_available(
            &self,
            _space_id: Id,
        ) -> futures_util::future::BoxFuture<'static, Result<bool, SpaceBackendError>> {
            Box::pin(async { Ok(true) })
        }

        fn read_directory(
            &self,
            _space_id: Id,
        ) -> futures_util::future::BoxFuture<'static, Result<OfflineDirectory, SpaceBackendError>>
        {
            let mut guard = self.directories.lock().unwrap();
            let directory = if guard.len() > 1 {
                guard.pop_front().unwrap()
            } else {
                guard.front().unwrap().clone()
            };
            Box::pin(async move { Ok(directory) })
        }

        fn departure_impact(
            &self,
            _space_id: Id,
            _subject: &str,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<neha_space::space_backend::DepartureImpact, SpaceBackendError>,
        > {
            Box::pin(async { Ok(neha_space::space_backend::DepartureImpact::default()) })
        }

        fn prepare_restore(
            &self,
            _space_id: Id,
        ) -> futures_util::future::BoxFuture<'static, Result<u64, SpaceBackendError>> {
            Box::pin(async { Ok(0) })
        }
    }

    #[tokio::test]
    async fn offline_remove_rechecks_caller_target_and_owner_roles_under_directory_lock() {
        let directory = tempdir().unwrap();
        let store = neha_host::store::HostStore::open_fast_for_test(directory.path())
            .await
            .unwrap();
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", true, 4)
            .await
            .unwrap();
        let admin = store
            .create_account("admin@example.com", "Admin", "hash", false, 1)
            .await
            .unwrap();
        let member = store
            .create_account("member@example.com", "Member", "hash", false, 1)
            .await
            .unwrap();
        let space = store
            .reserve_space(Id::new(), "locked-checks", "Locked", owner.id, 4, None)
            .await
            .unwrap();
        store.activate_space(space.id).await.unwrap();
        store
            .ensure_space_member(space.id, admin.id, "admin")
            .await
            .unwrap();
        store
            .ensure_space_member(space.id, member.id, "member")
            .await
            .unwrap();
        store
            .set_space_status(space.id, SpaceStatus::Disabled)
            .await
            .unwrap();

        let backend = Arc::new(SequenceSpaceBackend {
            directories: std::sync::Mutex::new(std::collections::VecDeque::new()),
        });
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.test".to_owned(),
                origin: "https://neha.test".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
            cp.space_backend = backend.clone();
        });
        let set_sequence = |sequence: Vec<OfflineDirectory>| {
            *backend.directories.lock().unwrap() = sequence.into();
        };

        let owner_local = Id::new();
        let admin_local = Id::new();
        let member_local = Id::new();
        let accounts = HashMap::from([
            (hosting.cp.subject(space.id, owner.id), owner_local),
            (hosting.cp.subject(space.id, admin.id), admin_local),
            (hosting.cp.subject(space.id, member.id), member_local),
        ]);

        let dir = |owner_r: Role, admin_r: Role, member_r: Role| OfflineDirectory {
            roles: vec![
                (owner_local, owner_r),
                (admin_local, admin_r),
                (member_local, member_r),
            ],
            accounts: accounts.clone(),
            roster_seq: None,
        };

        // 1. Demoted Admin passes pre-check (1st read = Admin), then fails post-lock check
        //    (2nd read = Member) inside depart_member; target remains active.
        set_sequence(vec![
            dir(Role::Owner, Role::Admin, Role::Member),
            dir(Role::Owner, Role::Member, Role::Member),
        ]);
        let err = hosting
            .remove_space_member(&admin, space.id, member.id)
            .await
            .expect_err("demoted Admin must be rejected under the directory lock");
        assert!(matches!(err, HostingError::Forbidden(_)), "{err:?}");
        assert_eq!(
            hosting
                .cp
                .store()
                .space_role(space.id, member.id)
                .await
                .unwrap()
                .as_deref(),
            Some("member")
        );
        assert!(
            hosting
                .cp
                .store()
                .pending_space_member_cleanups(space.id)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            hosting
                .cp
                .store()
                .space_role(space.id, admin.id)
                .await
                .unwrap()
                .as_deref(),
            Some("member")
        );

        // 2. Admin removing a newly-promoted Admin passes pre-check (1st read: target = Member),
        //    then fails post-lock check (2nd read: target = Admin); target remains active.
        set_sequence(vec![
            dir(Role::Owner, Role::Admin, Role::Member),
            dir(Role::Owner, Role::Admin, Role::Admin),
        ]);
        let err = hosting
            .remove_space_member(&admin, space.id, member.id)
            .await
            .expect_err("Admin must not remove a newly-promoted Admin");
        assert!(
            matches!(
                err,
                HostingError::Forbidden("an Admin removes only a Member")
            ),
            "{err:?}"
        );
        assert_eq!(
            hosting
                .cp
                .store()
                .space_role(space.id, member.id)
                .await
                .unwrap()
                .as_deref(),
            Some("admin")
        );
        assert!(
            hosting
                .cp
                .store()
                .pending_space_member_cleanups(space.id)
                .await
                .unwrap()
                .is_empty()
        );

        // 3. Ownership transfers to target between pre-check and depart_member lock:
        //    depart_member refuses to mark the new Owner departed and syncs new Owner.
        set_sequence(vec![
            dir(Role::Owner, Role::Admin, Role::Member),
            dir(Role::Admin, Role::Admin, Role::Owner),
        ]);
        let err = hosting
            .remove_space_member(&owner, space.id, member.id)
            .await
            .expect_err("depart_member must never depart a newly-transferred Owner");
        assert!(
            matches!(
                err,
                HostingError::Forbidden("the Space Owner cannot be removed")
            ),
            "{err:?}"
        );
        assert_eq!(
            hosting
                .cp
                .store()
                .space_role(space.id, member.id)
                .await
                .unwrap()
                .as_deref(),
            Some("owner")
        );
        assert!(
            hosting
                .cp
                .store()
                .pending_space_member_cleanups(space.id)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            hosting
                .cp
                .store()
                .space(space.id)
                .await
                .unwrap()
                .unwrap()
                .owner_account_id,
            member.id
        );

        // 4. Stale `space` reload in `remove_space_member`: Host DB still thinks `owner` owns
        //    the Space, while Record already transferred to `member`. Pre-check reloads `space`
        //    after refresh and rejects removing the real Owner.
        hosting
            .cp
            .store()
            .apply_space_directory(
                space.id,
                owner.id,
                &[
                    (owner.id, "owner"),
                    (admin.id, "admin"),
                    (member.id, "member"),
                ],
                None,
                None,
            )
            .await
            .unwrap();
        set_sequence(vec![dir(Role::Admin, Role::Member, Role::Owner)]);
        let err = hosting
            .remove_space_member(&owner, space.id, member.id)
            .await
            .expect_err("reloaded space.owner_account_id must reject removing the new Owner");
        assert!(
            matches!(
                err,
                HostingError::Forbidden("the Space Owner cannot be removed")
            ),
            "{err:?}"
        );
        assert_eq!(
            hosting
                .cp
                .store()
                .space_role(space.id, member.id)
                .await
                .unwrap()
                .as_deref(),
            Some("owner")
        );
        assert!(
            hosting
                .cp
                .store()
                .pending_space_member_cleanups(space.id)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(feature = "postgres")]
    mod postgres_tests {
        use super::*;

        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn offline_departure_holds_lifecycle_transfer_and_directory_locks_on_one_connection()
        {
            let Some(url) = crate::postgres::test_database_url() else {
                eprintln!(
                    "skipping PostgreSQL membership lock-pool test: NEHA_TEST_DATABASE_URL is not set"
                );
                return;
            };
            let (pool, schema) = crate::postgres::test_pool(&url).await.unwrap();
            let mut store = neha_host::store::HostStore::open_postgres((*pool).clone())
                .await
                .unwrap();
            // Worst-case directory lock pool: the lifecycle, transfer, and
            // directory locks must share one connection or the nested acquisition
            // starves waiting for itself.
            store
                .set_directory_lock_pool_size_for_test(1)
                .await
                .unwrap();

            let directory = tempdir().unwrap();
            let owner = store
                .create_account("lock-pool-owner@example.com", "Owner", "hash", true, 4)
                .await
                .unwrap();
            let leaving = store
                .create_account("lock-pool-leaving@example.com", "Leaving", "hash", false, 1)
                .await
                .unwrap();
            let removed = store
                .create_account("lock-pool-removed@example.com", "Removed", "hash", false, 1)
                .await
                .unwrap();
            let space = store
                .reserve_space(Id::new(), "lock-pool", "Lock Pool", owner.id, 4, None)
                .await
                .unwrap();
            store.activate_space(space.id).await.unwrap();
            store
                .ensure_space_member(space.id, leaving.id, "member")
                .await
                .unwrap();
            store
                .ensure_space_member(space.id, removed.id, "member")
                .await
                .unwrap();
            store
                .set_space_status(space.id, SpaceStatus::Disabled)
                .await
                .unwrap();

            let hosting = Hosting::for_test(
                Config {
                    root: directory.path().to_path_buf(),
                    storage: Storage::Local,
                    domain: "neha.test".to_owned(),
                    origin: "https://neha.test".to_owned(),
                    external_origin: None,
                    ui: None,
                    multi_space: true,
                    worker_config: None,
                    mailer: None,
                },
                store,
            );
            let owner_local = Id::new();
            let leaving_local = Id::new();
            let removed_local = Id::new();
            let directory = OfflineDirectory {
                roles: vec![
                    (owner_local, Role::Owner),
                    (leaving_local, Role::Member),
                    (removed_local, Role::Member),
                ],
                accounts: HashMap::from([
                    (hosting.cp.subject(space.id, owner.id), owner_local),
                    (hosting.cp.subject(space.id, leaving.id), leaving_local),
                    (hosting.cp.subject(space.id, removed.id), removed_local),
                ]),
                roster_seq: None,
            };
            let mut hosting = hosting;
            let cluster_pool = (*pool).clone();
            crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
                cp.space_backend = Arc::new(RemoteSpaceBackend { directory });
                // Cluster mode is where the lifecycle lock comes from the
                // directory lock pool; a one-connection pool exposes any nested
                // second acquisition immediately.
                cp.cluster_pool = neha_host::control_plane::ClusterPool::Postgres(cluster_pool);
            });

            let leave = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                hosting.leave_space(&leaving, space.id),
            )
            .await
            .expect("a one-connection directory lock pool must not deadlock a departure");
            assert!(
                matches!(leave, Err(HostingError::CleanupPending)),
                "{leave:?}"
            );
            let remove = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                hosting.remove_space_member(&owner, space.id, removed.id),
            )
            .await
            .expect("removing a Member also finishes on a one-connection lock pool");
            assert!(
                matches!(remove, Err(HostingError::MemberRemovalCleanupPending)),
                "{remove:?}"
            );
            assert_eq!(
                hosting
                    .cp
                    .store()
                    .pending_space_member_cleanups(space.id)
                    .await
                    .unwrap()
                    .len(),
                2
            );
            drop(hosting);
            neha_record_sql::postgres::drop_test_schema(&url, &schema)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn member_cleanup_task_guard_releases_space_on_panic() {
        let directory = tempdir().unwrap();
        let store = neha_host::HostStore::open(directory.path()).await.unwrap();
        let hosting = Arc::new(Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "neha.test".to_owned(),
                origin: "https://neha.test".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            store,
        ));
        let space_id = Id::new();
        assert!(
            hosting
                .member_cleanup_tasks
                .lock()
                .unwrap()
                .insert(space_id)
        );
        let guard = MemberCleanupTaskGuard {
            hosting: Arc::clone(&hosting),
            space_id,
        };
        let handle = tokio::spawn(async move {
            let _guard = guard;
            panic!("simulated cleanup panic");
        });
        let joined = handle.await;
        assert!(joined.is_err(), "spawned task panicked as expected");
        assert!(
            !hosting
                .member_cleanup_tasks
                .lock()
                .unwrap()
                .contains(&space_id),
            "panic inside member cleanup must release space_id from member_cleanup_tasks"
        );
    }
}
