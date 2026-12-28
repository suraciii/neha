//! Control Plane directory: the offline Space directory read and reconcile,
//! Space invitations, and the entry into a Space a redeemed invitation grants.

use std::collections::{HashMap, HashSet};
#[cfg(any(test, feature = "test-support"))]
use std::sync::Arc;

use neha::id::Id;
use neha_host_api::routes::{
    ReceivedSpaceInvitationAccepted, ReceivedSpaceInvitationView, SpaceView,
};

use super::*;

#[cfg(any(test, feature = "test-support"))]
pub type DirectoryPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static DIRECTORY_SYNC_FAILURES: std::sync::Mutex<Option<HashSet<Id>>> = std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
static OFFLINE_DIRECTORY_PAUSES: std::sync::Mutex<Option<HashMap<Id, DirectoryPause>>> =
    std::sync::Mutex::new(None);

#[cfg(any(test, feature = "test-support"))]
pub fn fail_next_directory_sync_for_test(space_id: Id) {
    if let Ok(mut failures) = DIRECTORY_SYNC_FAILURES.lock() {
        failures.get_or_insert_with(HashSet::new).insert(space_id);
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn pause_offline_directory_for_test(space_id: Id) -> DirectoryPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    if let Ok(mut pauses) = OFFLINE_DIRECTORY_PAUSES.lock() {
        pauses
            .get_or_insert_with(HashMap::new)
            .insert(space_id, pause.clone());
    }
    pause
}

#[cfg(any(test, feature = "test-support"))]
pub fn take_directory_sync_failure(id: Id) -> bool {
    DIRECTORY_SYNC_FAILURES
        .lock()
        .ok()
        .is_some_and(|mut failures| failures.get_or_insert_with(HashSet::new).remove(&id))
}

#[cfg(any(test, feature = "test-support"))]
pub fn has_directory_sync_failure(id: Id) -> bool {
    DIRECTORY_SYNC_FAILURES
        .lock()
        .ok()
        .and_then(|failures| failures.as_ref().map(|failures| failures.contains(&id)))
        .unwrap_or(false)
}

#[cfg(any(test, feature = "test-support"))]
pub fn has_offline_directory_pause(id: Id) -> bool {
    OFFLINE_DIRECTORY_PAUSES
        .lock()
        .ok()
        .and_then(|pauses| pauses.as_ref().map(|pauses| pauses.contains_key(&id)))
        .unwrap_or(false)
}

#[cfg(any(test, feature = "test-support"))]
pub async fn pause_offline_directory(id: Id) {
    let pause = OFFLINE_DIRECTORY_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

impl ControlPlane {
    /// Lazily populates `space_members.subject` for any pre-upgrade rows in
    /// one Space whose `subject` is still `NULL`.
    pub async fn ensure_space_member_subjects(&self, space_id: Id) -> Result<usize, HostError> {
        let missing = self
            .store
            .unbackfilled_space_member_accounts(space_id)
            .await?;
        if missing.is_empty() {
            return Ok(0);
        }
        let pairs: Vec<(Id, String)> = missing
            .into_iter()
            .map(|account_id| (account_id, self.subject(space_id, account_id)))
            .collect();
        self.store.set_space_member_subjects(space_id, &pairs).await
    }

    /// Resolves an active Member's Host Account id by indexed `(space_id, subject)`,
    /// backfilling pre-upgrade `NULL` subjects for that Space on a miss.
    pub async fn resolve_active_member_account(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<Option<Id>, HostError> {
        if let Some(account_id) = self
            .store
            .account_by_space_subject(space_id, subject)
            .await?
        {
            return Ok(Some(account_id));
        }
        // Always retry the indexed lookup after backfill even if this call
        // updated 0 rows: a concurrent task or Pod may have populated `subject`
        // between our first miss and our `UPDATE ... WHERE subject IS NULL`.
        let _ = self.ensure_space_member_subjects(space_id).await?;
        if let Some(account_id) = self
            .store
            .account_by_space_subject(space_id, subject)
            .await?
        {
            return Ok(Some(account_id));
        }
        if let Some(space) = self.store.space(space_id).await?
            && self.subject(space_id, space.owner_account_id) == subject
        {
            return Ok(Some(space.owner_account_id));
        }
        Ok(None)
    }

    /// Resolves any Member's Host Account id by indexed `(space_id, subject)`,
    /// including departed Members so deferred Deployment debits still settle
    /// against the right Account.
    pub async fn resolve_member_account_any(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<Option<Id>, HostError> {
        if let Some(account_id) = self
            .store
            .account_by_space_subject_any(space_id, subject)
            .await?
        {
            return Ok(Some(account_id));
        }
        let _ = self.ensure_space_member_subjects(space_id).await?;
        if let Some(account_id) = self
            .store
            .account_by_space_subject_any(space_id, subject)
            .await?
        {
            return Ok(Some(account_id));
        }
        if let Some(space) = self.store.space(space_id).await?
            && self.subject(space_id, space.owner_account_id) == subject
        {
            return Ok(Some(space.owner_account_id));
        }
        Ok(None)
    }

    /// Matches Space-local roles against delegated host Account subjects using
    /// the indexed `space_members.subject` column (after lazily backfilling any
    /// `NULL` subjects for this Space). Never scans deployment-wide Accounts.
    pub async fn resolve_space_directory(
        &self,
        space: Id,
        space_owner: Option<Id>,
        roles: &[(Id, neha::role::Role)],
        delegated: &HashMap<String, Id>,
    ) -> Result<(Option<Id>, Vec<(Id, &'static str)>), HostingError> {
        let role_by_local: HashMap<Id, neha::role::Role> = roles.iter().copied().collect();
        let expected_subjects: Vec<&str> = delegated
            .iter()
            .filter(|(_, local_id)| role_by_local.contains_key(local_id))
            .map(|(subject, _)| subject.as_str())
            .collect();
        if expected_subjects.is_empty() {
            return Ok((None, Vec::new()));
        }

        self.ensure_space_member_subjects(space).await?;
        let by_subject = self
            .store
            .accounts_by_space_subjects(space, &expected_subjects)
            .await?;

        let mut matched_locals = HashSet::with_capacity(expected_subjects.len());
        let mut directory = Vec::with_capacity(expected_subjects.len());
        let mut owner = None;

        for (subject, account_id) in by_subject {
            let Some(local_id) = delegated.get(&subject) else {
                continue;
            };
            let Some(role) = role_by_local.get(local_id) else {
                continue;
            };
            if !matched_locals.insert(*local_id) {
                continue;
            }
            if role.owns() {
                owner = Some(account_id);
            }
            directory.push((account_id, role.as_str()));
        }

        if let Some(space_owner) = space_owner {
            let owner_subject = self.subject(space, space_owner);
            if let Some(local_id) = delegated.get(&owner_subject)
                && let Some(role) = role_by_local.get(local_id)
                && matched_locals.insert(*local_id)
            {
                if role.owns() {
                    owner = Some(space_owner);
                }
                directory.push((space_owner, role.as_str()));
            }
        }

        Ok((owner, directory))
    }

    /// Reads and resolves one cold Space's offline directory while the caller
    /// already holds its per-Space ordering lock.
    pub async fn read_and_resolve_offline_directory(
        &self,
        space: &HostSpace,
    ) -> Result<Option<(Id, Vec<(Id, &'static str)>, Option<Seq>)>, HostingError> {
        let offline = match self.space_backend.read_directory(space.id).await {
            Ok(offline) => offline,
            // Only a Space still being created has no Record yet. An active or
            // frozen Space that lost its home must not fall back to a stale
            // host Owner.
            Err(SpaceBackendError::DirectoryUnavailable)
                if space.status == SpaceStatus::Creating =>
            {
                return Ok(None);
            }
            Err(SpaceBackendError::DirectoryUnavailable) => {
                return Err(HostingError::DirectoryUnavailable);
            }
            Err(error) => return Err(error.into()),
        };
        let roles = offline.roles;
        let (owner, mut directory) = self
            .resolve_space_directory(
                space.id,
                Some(space.owner_account_id),
                &roles,
                &offline.accounts,
            )
            .await?;
        let Some(owner) = owner.or_else(|| {
            // A Space created and owned by the deployment root may not have a
            // delegated local Account yet. Only when no Member mapped at all
            // may its host row stand in; a partially mapped Record must not
            // fall back to a stale Owner.
            (directory.is_empty() && roles.iter().any(|(_, role)| role.owns()))
                .then_some(space.owner_account_id)
        }) else {
            return Err(HostingError::Message(
                "the Space Record has no Owner".to_owned(),
            ));
        };
        if !directory.iter().any(|(account, _)| *account == owner) {
            directory.push((owner, "owner"));
        }
        Ok(Some((owner, directory, offline.roster_seq)))
    }

    /// Rebuilds one Space's directory from its durable Record without opening
    /// the Space. This covers a cold or disabled Space after a role change or
    /// transfer, where no runtime is available to reconcile from.
    pub async fn sync_directory_offline_inner(
        &self,
        space: &HostSpace,
        transfer_lock: Option<store::HostSpaceTransferLock>,
    ) -> Result<bool, HostingError> {
        #[cfg(any(test, feature = "test-support"))]
        if take_directory_sync_failure(space.id) {
            return Err(HostingError::Unavailable(
                "the Space directory sync failed; retry the command".to_owned(),
            ));
        }
        let pause_pending = {
            #[cfg(any(test, feature = "test-support"))]
            {
                has_offline_directory_pause(space.id)
            }
            #[cfg(not(any(test, feature = "test-support")))]
            {
                false
            }
        };
        let has_transfer_lock = transfer_lock.is_some();
        if !pause_pending
            && !has_transfer_lock
            && let Some(synced_seq) = space.directory_synced_seq
        {
            match self.space_backend.roster_watermark(space.id).await {
                Ok(Some(watermark)) if watermark > Seq::ZERO && watermark == synced_seq => {
                    self.space_control()?.clear_directory_sync_pending(space.id);
                    return Ok(false);
                }
                Ok(_) => {}
                Err(SpaceBackendError::DirectoryUnavailable)
                    if space.status == SpaceStatus::Creating =>
                {
                    return Ok(false);
                }
                Err(SpaceBackendError::DirectoryUnavailable) => {
                    return Err(HostingError::DirectoryUnavailable);
                }
                Err(error) => return Err(error.into()),
            }
        }
        // The offline reader must serialize with in-process role and transfer
        // commits, then read the Record only after acquiring that ordering.
        let serial = self.space_control()?.directory_sync_lock(space.id).await;
        let _serial = serial.lock().await;
        let directory_lock = match transfer_lock {
            Some(lock) => {
                self.store
                    .upgrade_transfer_to_directory_lock(lock, space.id)
                    .await?
            }
            None => self.store.lock_space_directory(space.id).await?,
        };
        let space = self
            .store
            .space(space.id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if !pause_pending
            && !has_transfer_lock
            && let Some(synced_seq) = space.directory_synced_seq
            && let Ok(Some(watermark)) = self.space_backend.roster_watermark(space.id).await
            && watermark > Seq::ZERO
            && watermark == synced_seq
        {
            self.space_control()?.clear_directory_sync_pending(space.id);
            return Ok(false);
        }
        let Some((owner, directory, roster_seq)) =
            self.read_and_resolve_offline_directory(&space).await?
        else {
            return Ok(false);
        };
        #[cfg(any(test, feature = "test-support"))]
        pause_offline_directory(space.id).await;
        self.store
            .apply_space_directory_locked(
                directory_lock,
                space.id,
                owner,
                &directory,
                self.directory_operator_owner(owner),
                roster_seq,
            )
            .await?;
        self.space_control()?.clear_directory_sync_pending(space.id);
        Ok(true)
    }

    /// Creates an invitation for a Settings request id. A replay returns no URL.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_space_invitation_idempotent(
        &self,
        account: &HostAccount,
        space_id: Id,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        request_id: Option<&str>,
    ) -> Result<(Option<String>, HostSpaceInvitation), HostingError> {
        let requested_id = request_id.map(|request_id| {
            Id::from_deterministic(
                0,
                &[
                    b"neha-space-invitation-request-v1".as_slice(),
                    space_id.as_uuid().as_bytes(),
                    request_id.as_bytes(),
                ],
            )
        });
        self.create_space_invitation_with(
            account,
            space_id,
            label,
            max_uses,
            landing_kind,
            landing_id,
            requested_id,
        )
        .await
    }

    /// Normalizes a direct invitation recipient to the identifier this
    /// deployment signs in with.
    fn normalize_invitation_recipient(&self, raw: &str) -> Result<String, HostingError> {
        let normalized = if self.policy.security.require_email {
            store::normalize_email(raw)
        } else {
            store::normalize_username(raw)
        };
        normalized.map_err(|_| {
            HostingError::Host(HostError::Invalid(
                "enter a valid recipient for the invitation".to_owned(),
            ))
        })
    }

    /// Creates one direct Space invitation for an existing Settings request id.
    ///
    /// The recipient is normalized to the deployment's sign-in identifier.
    /// Only an Account that already belongs to the Space is named in a
    /// conflict; whether any other Account exists never shows in the answer or
    /// its timing. A replayed request id returns the stored row without naming
    /// the recipient again.
    pub async fn create_direct_space_invitation_idempotent(
        &self,
        account: &HostAccount,
        space_id: Id,
        label: Option<&str>,
        recipient: &str,
        request_id: Option<&str>,
    ) -> Result<HostSpaceInvitation, HostingError> {
        if !self.direct_space_invitations_enabled().await {
            return Err(HostingError::DirectInvitationsUnavailable);
        }
        let recipient = self.normalize_invitation_recipient(recipient)?;
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.status != SpaceStatus::Active
            || !matches!(
                self.store
                    .space_role(space_id, account.id)
                    .await?
                    .as_deref(),
                Some("owner" | "admin")
            )
        {
            return Err(HostingError::NotFound("no such Space"));
        }
        let requested_id = request_id.map(|request_id| {
            Id::from_deterministic(
                0,
                &[
                    b"neha-space-invitation-request-v1".as_slice(),
                    space_id.as_uuid().as_bytes(),
                    request_id.as_bytes(),
                ],
            )
        });
        let invitation = self
            .store
            .create_direct_space_invitation(
                account.id,
                space_id,
                SPACE_INVITATION_TTL,
                label,
                &recipient,
                requested_id,
            )
            .await
            .map_err(|error| match error {
                HostError::RecipientAlreadyMember => HostingError::RecipientAlreadyMember,
                HostError::InvitationLimitReached => HostingError::InvitationLimitReached,
                other => HostingError::Host(other),
            })?;
        self.space_control()?
            .record_invitation_changed(
                space_id,
                account.id,
                &format!("space-invitation:{}", invitation.id),
            )
            .await;
        Ok(invitation)
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_space_invitation_with(
        &self,
        account: &HostAccount,
        space_id: Id,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        requested_id: Option<Id>,
    ) -> Result<(Option<String>, HostSpaceInvitation), HostingError> {
        let space = self
            .store
            .space(space_id)
            .await?
            .ok_or(HostingError::NotFound("no such Space"))?;
        if space.status != SpaceStatus::Active
            || !matches!(
                self.store
                    .space_role(space_id, account.id)
                    .await?
                    .as_deref(),
                Some("owner" | "admin")
            )
        {
            return Err(HostingError::NotFound("no such Space"));
        }
        let (token, invitation) = self
            .store
            .create_space_invitation_idempotent(
                account.id,
                space_id,
                SPACE_INVITATION_TTL,
                label,
                max_uses,
                landing_kind,
                landing_id,
                requested_id,
                self.key.bytes(),
            )
            .await?;
        self.space_control()?
            .record_invitation_changed(
                space_id,
                account.id,
                &format!("space-invitation:{}", invitation.id),
            )
            .await;
        Ok((
            token.map(|token| format!("{}/space-invite#{token}", self.sharing_origin())),
            invitation,
        ))
    }

    /// Returns one Space's invitation metadata to its Owner or Admin.
    pub async fn list_space_invitations(
        &self,
        account: &HostAccount,
        space_id: Id,
    ) -> Result<Vec<HostSpaceInvitationSummary>, HostingError> {
        if !matches!(
            self.store
                .space_role(space_id, account.id)
                .await?
                .as_deref(),
            Some("owner" | "admin")
        ) {
            return Err(HostingError::NotFound("no such Space"));
        }
        Ok(self.store.list_space_invitations(space_id).await?)
    }

    /// Resolves the identifier direct invitations address for `account`,
    /// applying the email-verification gate shared by every received endpoint.
    fn received_invitation_recipient(&self, account: &HostAccount) -> Result<String, HostingError> {
        if self.policy.security.require_email && !account.email_verified {
            return Err(HostingError::EmailUnverified);
        }
        let recipient = if self.policy.security.require_email {
            store::normalize_email(
                account
                    .email
                    .as_deref()
                    .ok_or(HostingError::EmailUnverified)?,
            )
        } else {
            store::normalize_username(
                account
                    .username
                    .as_deref()
                    .ok_or(HostingError::EmailUnverified)?,
            )
        };
        recipient.map_err(|_| HostingError::EmailUnverified)
    }

    /// Counts pending direct invitations addressed to the signed-in Account.
    ///
    /// A gate refusal or store failure reads as zero: the badge is a hint.
    pub async fn received_space_invitation_count(&self, account: &HostAccount) -> u32 {
        if !self.direct_space_invitations_enabled().await {
            return 0;
        }
        let Ok(recipient) = self.received_invitation_recipient(account) else {
            return 0;
        };
        let now = Timestamp::now().as_microseconds();
        self.store
            .count_received_space_invitations(&recipient, now)
            .await
            .unwrap_or(0)
    }

    /// Lists the pending direct Space invitations addressed to one Account.
    pub async fn received_space_invitations(
        &self,
        account: &HostAccount,
    ) -> Result<Vec<ReceivedSpaceInvitationView>, HostingError> {
        let recipient = self.received_invitation_recipient(account)?;
        if !self.direct_space_invitations_enabled().await {
            return Ok(Vec::new());
        }
        let now = Timestamp::now().as_microseconds();
        Ok(self
            .store
            .received_space_invitations(&recipient, now)
            .await?
            .into_iter()
            .map(|row| ReceivedSpaceInvitationView {
                id: row.invitation.id,
                space_id: row.invitation.space_id,
                space_name: row.space_name,
                space_address: row.space_address,
                inviter: row.inviter,
                role: "member".to_owned(),
                created_at: row.invitation.created_at,
                expires_at: row.invitation.expires_at,
            })
            .collect())
    }

    /// Projects one Space and the signed-in Account's role into the listing
    /// view shared by the Space listing and an accepted invitation.
    pub fn space_view(&self, space: HostSpace, role: Option<String>) -> SpaceView {
        SpaceView {
            url: self.shared_space_origin_of(&space),
            role,
            space,
        }
    }

    /// Accepts one received direct invitation and opens the Space for its
    /// recipient.
    ///
    /// Membership and consumption commit before the Space opens, so a retry
    /// after a handoff failure stays idempotent.
    pub async fn accept_received_space_invitation(
        &self,
        account: &HostAccount,
        session: &HostSession,
        invitation_id: Id,
        local_name: Option<&str>,
    ) -> Result<ReceivedSpaceInvitationAccepted, HostingError> {
        let recipient = self.received_invitation_recipient(account)?;
        if !self.direct_space_invitations_enabled().await {
            return Err(HostingError::DirectInvitationsUnavailable);
        }
        let local_name = match local_name.map(str::trim) {
            Some(name) if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_CHARS => {
                return Err(HostingError::Host(HostError::InvalidDisplayName));
            }
            name => name,
        };
        let (invitation, _inserted) = self
            .store
            .accept_received_space_invitation(invitation_id, account.id, &recipient)
            .await
            .map_err(received_invitation_error)?;
        let space = self
            .store
            .space(invitation.space_id)
            .await?
            .filter(|space| space.status == SpaceStatus::Active)
            .ok_or(HostingError::NotFound("no such Space"))?;
        let url = self
            .finish_space_invitation_acceptance(
                account,
                session,
                space.id,
                &space.address,
                local_name,
                &invitation,
                invitation.landing_kind.is_some(),
            )
            .await?;
        let role = self.store.space_role(space.id, account.id).await?;
        let view = self.space_view(space, role);
        Ok(ReceivedSpaceInvitationAccepted { space: view, url })
    }

    /// Declines one received direct invitation.
    pub async fn decline_received_space_invitation(
        &self,
        account: &HostAccount,
        invitation_id: Id,
    ) -> Result<(), HostingError> {
        let recipient = self.received_invitation_recipient(account)?;
        if !self.direct_space_invitations_enabled().await {
            return Err(HostingError::DirectInvitationsUnavailable);
        }
        self.store
            .decline_received_space_invitation(invitation_id, account.id, &recipient)
            .await
            .map_err(received_invitation_error)?;
        if let Some(invitation) = self.store.space_invitation_by_id(invitation_id).await? {
            self.space_control()?
                .record_invitation_changed(
                    invitation.space_id,
                    account.id,
                    &format!("space-invitation-decline:{invitation_id}"),
                )
                .await;
        }
        Ok(())
    }

    /// Records the secret-free invitation-changed notice after one acceptance
    /// or registration commits. A notice failure never reverses the committed
    /// Membership, and a retry is safe to record again.
    pub(crate) async fn record_invitation_accepted(
        &self,
        space_id: Id,
        caller: Id,
        invitation_id: Id,
    ) {
        let command = format!("space-invitation-accept:{invitation_id}");
        match self.space_control() {
            Ok(control) => {
                control
                    .record_invitation_changed(space_id, caller, &command)
                    .await
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.invitation_accept_notice_failed",
                    space = %space_id,
                    invitation = %invitation_id,
                    error = %error,
                    "the accepted invitation notice could not be recorded"
                );
            }
        }
    }

    /// Revokes one unused Space invitation for its creator or a current
    /// Owner/Admin of the Space.
    ///
    /// An invitation from another Space or an absent row is reported as not
    /// found before any role check, so no cross-Space existence leaks.
    pub async fn revoke_space_invitation(
        &self,
        account: &HostAccount,
        space_id: Id,
        invitation_id: Id,
    ) -> Result<(), HostingError> {
        let invitation = self
            .store
            .space_invitation_by_id(invitation_id)
            .await?
            .filter(|invitation| invitation.space_id == space_id)
            .ok_or(HostingError::NotFound("no such invitation"))?;
        let role = self.store.space_role(space_id, account.id).await?;
        let can_manage = invitation.created_by == account.id
            || matches!(role.as_deref(), Some("owner" | "admin"));
        if !can_manage {
            // Keep the pre-existing hidden refusal for unrelated Members.
            return Err(HostingError::NotFound("no such Space"));
        }
        if self
            .store
            .revoke_space_invitation(space_id, invitation_id)
            .await?
        {
            self.space_control()?
                .record_invitation_changed(
                    space_id,
                    account.id,
                    &format!("space-invitation-revoke:{invitation_id}"),
                )
                .await;
            Ok(())
        } else {
            Err(HostingError::NotFound("no such invitation"))
        }
    }

    /// Returns the public facts a live Space invitation reveals.
    pub async fn lookup_space_invitation(
        &self,
        token: &str,
        viewer: Option<Id>,
    ) -> Result<SpaceInvitationInfo, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let invitation = self
            .store
            .space_invitation(token)
            .await?
            .filter(|invitation| invitation.revoked_at.is_none())
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        let used = invitation.used_at.is_some();
        if invitation.expires_at <= Timestamp::now().as_microseconds()
            || (used && viewer != self.store.space_invitation_used_by(token).await?)
        {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let space = self
            .store
            .space(invitation.space_id)
            .await?
            .filter(|space| {
                space.id == invitation.space_id
                    && space.status == SpaceStatus::Active
                    && space.deleted_at.is_none()
            })
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        let inviter =
            self.store
                .account(invitation.created_by)
                .await?
                .ok_or(HostingError::NotFound(
                    "the invitation is not valid or has expired",
                ))?;
        let (landing_kind, landing_id, landing_title) =
            match (invitation.landing_kind, invitation.landing_id) {
                (Some(kind), Some(id)) if matches!(kind.as_str(), "board" | "group" | "bot") => {
                    match self.space_control() {
                        Ok(control) => {
                            match control.invitation_landing_title(space.id, &kind, id).await {
                                Some(title) => (Some(kind), Some(id), Some(title)),
                                None => (None, None, None),
                            }
                        }
                        Err(_) => (None, None, None),
                    }
                }
                _ => (None, None, None),
            };
        let space_url = Some(self.shared_space_origin_of(&space));
        Ok(SpaceInvitationInfo {
            space_name: space.name,
            space_address: space.address,
            space_url,
            inviter: inviter.display_name,
            role: "member".to_owned(),
            landing_kind,
            landing_id,
            landing_title,
        })
    }

    /// Accepts a Space invitation and finishes the delegated handoff.
    ///
    /// Membership and consumption commit before the Space opens. If opening or
    /// provisioning then fails, the same Account can retry the consumed token:
    /// the store recognizes its existing Membership and the handoff remains
    /// idempotent.
    pub async fn accept_space_invitation(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        token: &str,
        local_name: Option<&str>,
    ) -> Result<String, HostingError> {
        let local_name = match local_name.map(str::trim) {
            Some(name) if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_CHARS => {
                return Err(HostingError::Host(HostError::InvalidDisplayName));
            }
            name => name,
        };
        if !store::canonical_invitation_token(token) {
            return Err(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ));
        }
        let space_id = self
            .store
            .space_invitation_info(token)
            .await?
            .map(|(space_id, _, _, _)| space_id)
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        let space = self
            .store
            .space(space_id)
            .await?
            .filter(|space| space.status == SpaceStatus::Active)
            .ok_or(HostingError::NotFound("no such Space"))?;
        let accepted = self
            .store
            .accept_space_invitation_outcome(token, account.id)
            .await?;
        let space_id = accepted.invitation.space_id;
        let apply_landing = accepted.apply_landing;
        self.finish_space_invitation_acceptance(
            account,
            session,
            space_id,
            &space.address,
            local_name,
            &accepted.invitation,
            apply_landing,
        )
        .await
    }

    /// Accepts a Space invitation named by its identifier and finishes the
    /// delegated handoff.
    ///
    /// The Desktop handoff state carries the identifier instead of the token,
    /// so this repeats the checks of [`Self::accept_space_invitation`] on the
    /// stored row and then runs the same acceptance.
    pub async fn accept_space_invitation_by_id(
        &self,
        account: &HostAccount,
        session: &HostSession,
        invitation_id: Id,
    ) -> Result<String, HostingError> {
        let space_id = self
            .store
            .space_invitation_by_id(invitation_id)
            .await?
            .filter(|invitation| invitation.revoked_at.is_none())
            .map(|invitation| invitation.space_id)
            .ok_or(HostingError::NotFound(
                "the invitation is not valid or has expired",
            ))?;
        let space = self
            .store
            .space(space_id)
            .await?
            .filter(|space| space.status == SpaceStatus::Active)
            .ok_or(HostingError::NotFound("no such Space"))?;
        let accepted = self
            .store
            .accept_space_invitation_by_id_outcome(invitation_id, account.id)
            .await?;
        let space_id = accepted.invitation.space_id;
        let apply_landing = accepted.apply_landing;
        self.finish_space_invitation_acceptance(
            account,
            session,
            space_id,
            &space.address,
            None,
            &accepted.invitation,
            apply_landing,
        )
        .await
    }

    /// Opens the Space and enters it as the accepting Account after Membership
    /// and invitation consumption committed.
    #[allow(clippy::too_many_arguments)]
    async fn finish_space_invitation_acceptance(
        &self,
        account: &HostAccount,
        session: &HostSession,
        space_id: Id,
        address: &str,
        local_name: Option<&str>,
        invitation: &HostSpaceInvitation,
        apply_landing: bool,
    ) -> Result<String, HostingError> {
        // The entry path applies the landing grant only when these facts are
        // present, so omit them when the acceptance is owed no landing.
        let (invitation_id, landing_kind, landing_id, inviter_subject) = if apply_landing {
            (
                Some(invitation.id),
                invitation.landing_kind.as_deref(),
                invitation.landing_id,
                Some(self.subject(space_id, invitation.created_by)),
            )
        } else {
            (None, None, None, None)
        };
        self.withdraw_desktop_session_tickets().await?;
        let result = async {
            let control = self.space_control()?;
            control.ensure_space_open(address).await?;
            control
                .enter_space_from_invitation(
                    account,
                    session,
                    space_id,
                    local_name,
                    invitation_id,
                    landing_kind,
                    landing_id,
                    inviter_subject.as_deref(),
                )
                .await
        }
        .await;
        if result.is_ok() {
            self.record_invitation_accepted(space_id, account.id, invitation.id)
                .await;
        }
        if let Err(error) = &result {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space_invitation.accept_incomplete",
                space = %space_id,
                account = %account.id,
                error = %error,
                "Membership was saved; retrying the invitation is safe"
            );
        }
        result
    }

    /// Creates and signs in a new Account from a Space invitation, then
    /// finishes the delegated handoff. The Account, Membership, invitation
    /// consumption, email code, and root Session commit together. If opening or
    /// provisioning fails afterwards, the person can sign in and open the Space
    /// from Your Spaces to repair the local Membership. A display-name conflict
    /// returns the committed Account and root Session so the caller can keep the
    /// person signed in and retry acceptance with another name.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_space_invitation(
        self: &Arc<Self>,
        token: &str,
        email: Option<&str>,
        display_name: &str,
        password: &str,
        code: Option<&str>,
        local_name: Option<&str>,
    ) -> Result<SpaceInvitationRegistration, HostingError> {
        if !store::canonical_invitation_token(token) {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        let invitation = self
            .store
            .space_invitation(token)
            .await?
            .ok_or(HostError::Invitation(
                "the invitation is not valid or has expired",
            ))?;
        let email = if self.policy.security.require_email {
            let email = store::normalize_email(
                email.ok_or_else(|| HostingError::Message("an email is required".to_owned()))?,
            )?;
            HostStore::validate_signup(&email, display_name)?;
            Some(email)
        } else {
            None
        };
        let username = if self.policy.security.require_email {
            None
        } else {
            let username =
                store::normalize_username(local_name.ok_or_else(|| {
                    HostingError::Message(EMAIL_INVITATIONS_UNAVAILABLE.to_owned())
                })?)?;
            HostStore::validate_local_signup(&username, display_name)?;
            Some(username)
        };
        if password.len() < crate::password::MIN_PASSWORD_BYTES {
            return Err(HostingError::PasswordTooShort);
        }
        let local_name = match local_name.map(str::trim) {
            Some(name) if name.is_empty() || name.chars().count() > MAX_DISPLAY_NAME_CHARS => {
                return Err(HostingError::Host(HostError::InvalidDisplayName));
            }
            name => name,
        };
        let now = Timestamp::now().as_microseconds();
        if invitation.revoked_at.is_some() {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        if invitation.expires_at <= now {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        let space = self
            .store
            .space(invitation.space_id)
            .await?
            .filter(|space| space.status == SpaceStatus::Active)
            .ok_or(HostError::Invitation("the Space is no longer available"))?;
        if invitation.is_exhausted() {
            return Err(HostError::Invitation("the invitation is not valid or has expired").into());
        }
        if let Some(email) = &email
            && self.store.account_by_email(email).await?.is_some()
        {
            return Err(HostError::AccountExists.into());
        }
        if let Some(username) = &username
            && self.store.account_by_username(username).await?.is_some()
        {
            return Err(HostError::AccountExists.into());
        }
        let require_code = self.verification_required();
        let purpose = store::space_invitation_code_purpose(invitation.id);
        if let Some(email) = &email
            && require_code
            && !self
                .store
                .check_email_code(&purpose, email, code.unwrap_or_default())
                .await?
        {
            return Err(Self::invalid_email_code());
        }
        let permit = Arc::clone(&self.password_work)
            .acquire_owned()
            .await
            .map_err(|_| HostingError::Message("the deployment is shutting down".to_owned()))?;
        let password = password.to_owned();
        let password_hash_params = self.password_hash_params;
        let hash = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            password_hash_params.hash_password(&password)
        })
        .await
        .map_err(|_| HostingError::Message("password work was interrupted".to_owned()))??;
        let session_token = store::random_token();
        let session_hash = store::hash_token(&session_token);
        let membership_name = if self.policy.security.require_email {
            local_name
        } else {
            None
        };
        let (account, session, space_id) = match (email, username) {
            (Some(email), None) => {
                self.store
                    .register_space_account(
                        token,
                        &email,
                        display_name,
                        &hash,
                        &session_hash,
                        code,
                        require_code,
                        None,
                    )
                    .await?
            }
            (None, Some(username)) => {
                self.store
                    .register_local_space_account(
                        token,
                        &username,
                        display_name,
                        &hash,
                        &session_hash,
                    )
                    .await?
            }
            _ => {
                return Err(HostingError::Message(
                    "the invitation registration is inconsistent".to_owned(),
                ));
            }
        };
        self.grant_initial_credit_if_eligible(&account).await;
        if let Err(error) = self.withdraw_desktop_session_tickets().await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.desktop_session.withdraw_failed",
                space = %space_id,
                account = %account.id,
                error = %error,
                "the Desktop session ticket could not be withdrawn after a member joined"
            );
        }
        let inviter_subject = self.subject(space_id, invitation.created_by);
        let result = async {
            let control = self.space_control()?;
            control.ensure_space_open(&space.address).await?;
            control
                .enter_space_from_invitation(
                    &account,
                    &session,
                    space_id,
                    membership_name,
                    Some(invitation.id),
                    invitation.landing_kind.as_deref(),
                    invitation.landing_id,
                    Some(&inviter_subject),
                )
                .await
        }
        .await;
        if let Err(error) = &result {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space_invitation.register_incomplete",
                space = %space_id,
                account = %account.id,
                error = %error,
                "The Account and Membership were saved; signing in and opening the Space is safe"
            );
        }
        match result {
            Ok(url) => {
                self.record_invitation_accepted(space_id, account.id, invitation.id)
                    .await;
                Ok(SpaceInvitationRegistration::Complete {
                    account,
                    url,
                    session_token,
                })
            }
            Err(HostingError::SpaceNameTaken) => Ok(SpaceInvitationRegistration::NameTaken {
                account,
                session_token,
            }),
            Err(HostingError::MemberProvisionPending) => Ok(SpaceInvitationRegistration::Pending {
                account,
                session_token,
            }),
            Err(error) => Err(error),
        }
    }
}

/// Maps a store refusal on a received invitation: an unknown or misaddressed
/// row is absent, while a stale state keeps its own conflict code.
fn received_invitation_error(error: HostError) -> HostingError {
    match error {
        HostError::Invitation(message) => HostingError::NotFound(message),
        other => HostingError::Host(other),
    }
}
