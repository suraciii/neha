//! The Hosting implementation of Space-scoped Settings directory operations.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::time::Timestamp;

use neha_host::store;
use neha_space::identity::Account;
use neha_space::server::{
    BoxFuture, SpaceDirectory, SpaceDirectoryError, SpaceDirectoryInvitation,
    SpaceDirectoryInvitationCreated, SpaceDirectoryMember, SpaceTransferLock,
};
use neha_space::space_backend::DepartureImpact;

use super::{HostAccount, HostSpace, HostSpaceInvitation, Hosting, HostingError, SpaceStatus};

/// Owns the Hosting handle behind a Space's scoped directory seam.
pub(super) struct HostingDirectory(Arc<Hosting>);

impl std::ops::Deref for HostingDirectory {
    type Target = Hosting;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Hosting {
    /// Returns this deployment's Space-scoped Settings directory seam.
    pub(crate) fn directory(self: &Arc<Self>) -> Arc<dyn SpaceDirectory> {
        Arc::new(HostingDirectory(Arc::clone(self)))
    }

    /// Resolves a live Space Session to its caller and checks that it still
    /// belongs to this active Space.
    async fn directory_caller(
        &self,
        space_id: &str,
        caller_session: Id,
    ) -> Result<(HostSpace, HostAccount), SpaceDirectoryError> {
        let space_id = parse_space(space_id)?;
        let space = self
            .cp
            .spaces()
            .space(space_id)
            .await
            .map_err(directory_error)?
            .filter(|space| space.status == SpaceStatus::Active && space.deleted_at.is_none())
            .ok_or_else(|| SpaceDirectoryError::not_found("no such Space"))?;
        // Cached roles are only an index. Reconcile before authorizing any
        // Settings action so a demotion whose first sync failed cannot leave an
        // Admin usable until an unrelated Host read happens.
        let synced = self.sync_space_checked(&space).await.map_err(|error| {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.settings_sync_failed",
                space = %space_id,
                error = %error,
                "a Settings request was refused before directory authorization"
            );
            SpaceDirectoryError::unavailable(
                "the Space directory is unavailable; retry the request",
            )
        })?;
        let space = if synced {
            self.cp
                .spaces()
                .space(space_id)
                .await
                .map_err(directory_error)?
                .filter(|space| space.status == SpaceStatus::Active && space.deleted_at.is_none())
                .ok_or_else(|| SpaceDirectoryError::not_found("no such Space"))?
        } else {
            space
        };
        let account_id = self
            .cp
            .sessions()
            .host_session_account(space_id, caller_session)
            .await
            .map_err(directory_error)?
            .or(self
                .cp
                .sessions()
                .space_session_account(space_id, caller_session)
                .await
                .map_err(directory_error)?)
            .ok_or_else(|| SpaceDirectoryError::not_found("no such Member"))?;
        let account = self
            .cp
            .accounts()
            .account(account_id)
            .await
            .map_err(directory_error)?
            .filter(|account| account.status == "active")
            .ok_or_else(|| SpaceDirectoryError::not_found("no such Member"))?;
        if self
            .cp
            .spaces()
            .space_membership(space_id, account.id)
            .await
            .map_err(directory_error)?
            .is_none()
        {
            return Err(SpaceDirectoryError::not_found("no such Member"));
        }
        Ok((space, account))
    }

    /// Resolves a delegated subject to its active Host Account in this active
    /// Space, after the same directory reconciliation `directory_caller` runs.
    async fn directory_subject_caller(
        &self,
        space_id: &str,
        subject: &str,
    ) -> Result<(HostSpace, HostAccount), SpaceDirectoryError> {
        let space_id = parse_space(space_id)?;
        let space = self
            .cp
            .spaces()
            .space(space_id)
            .await
            .map_err(directory_error)?
            .filter(|space| space.status == SpaceStatus::Active && space.deleted_at.is_none())
            .ok_or_else(|| SpaceDirectoryError::not_found("no such Space"))?;
        let synced = self.sync_space_checked(&space).await.map_err(|error| {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.settings_sync_failed",
                space = %space_id,
                error = %error,
                "an invitation request was refused before directory authorization"
            );
            SpaceDirectoryError::unavailable(
                "the Space directory is unavailable; retry the request",
            )
        })?;
        let space = if synced {
            self.cp
                .spaces()
                .space(space_id)
                .await
                .map_err(directory_error)?
                .filter(|space| space.status == SpaceStatus::Active && space.deleted_at.is_none())
                .ok_or_else(|| SpaceDirectoryError::not_found("no such Space"))?
        } else {
            space
        };
        let account_id = self
            .cp
            .resolve_active_member_account(space.id, subject)
            .await
            .map_err(directory_error)?
            .ok_or_else(|| SpaceDirectoryError::not_found("no such Member"))?;
        let account = self
            .cp
            .accounts()
            .account(account_id)
            .await
            .map_err(directory_error)?
            .filter(|account| account.status == "active")
            .ok_or_else(|| SpaceDirectoryError::not_found("no such Member"))?;
        if self
            .cp
            .spaces()
            .space_membership(space.id, account.id)
            .await
            .map_err(directory_error)?
            .is_none()
        {
            return Err(SpaceDirectoryError::not_found("no such Member"));
        }
        Ok((space, account))
    }

    /// Reads the readable title of one Board, Group, or Bot landing target.
    pub(super) async fn landing_title(
        &self,
        space_id: Id,
        kind: &str,
        landing_id: Id,
    ) -> Option<String> {
        if !matches!(kind, "board" | "group" | "bot") {
            return None;
        }
        self.cp
            .space_backend
            .landing_title(space_id, kind, landing_id)
            .await
            .ok()
            .flatten()
    }

    /// Resolves the landing fields an invitation response may reveal, omitting
    /// every one of them when the target was deleted or is unreadable.
    async fn landing_fields(
        &self,
        space_id: Id,
        landing_kind: Option<String>,
        landing_id: Option<Id>,
    ) -> (Option<String>, Option<Id>, Option<String>) {
        match (landing_kind, landing_id) {
            (Some(kind), Some(id)) if matches!(kind.as_str(), "board" | "group" | "bot") => {
                match self.landing_title(space_id, &kind, id).await {
                    Some(title) => (Some(kind), Some(id), Some(title)),
                    None => (None, None, None),
                }
            }
            _ => (None, None, None),
        }
    }

    /// Builds the secret-free invitation shape one response returns.
    async fn directory_invitation(
        &self,
        space_id: Id,
        invitation: HostSpaceInvitation,
        can_manage: bool,
    ) -> SpaceDirectoryInvitation {
        let now = Timestamp::now().as_microseconds();
        let status = invitation_status(invitation.status(now)).to_owned();
        let (landing_kind, landing_id, landing_title) = self
            .landing_fields(space_id, invitation.landing_kind, invitation.landing_id)
            .await;
        SpaceDirectoryInvitation {
            id: invitation.id,
            created_at: invitation.created_at,
            expires_at: invitation.expires_at,
            status,
            label: invitation.label,
            max_uses: invitation.max_uses,
            use_count: invitation.use_count,
            kind: invitation_kind(invitation.kind).to_owned(),
            recipient: can_manage.then_some(invitation.recipient).flatten(),
            landing_kind,
            landing_id,
            landing_title,
            can_manage,
        }
    }

    /// Re-derives one pending link invitation's URL for its creator or a Space
    /// Owner/Admin.
    async fn invitation_url_for_caller(
        &self,
        space: &HostSpace,
        caller: &HostAccount,
        invitation_id: Id,
    ) -> Result<String, SpaceDirectoryError> {
        let invitation = self
            .cp
            .spaces()
            .space_invitation_by_id(invitation_id)
            .await
            .map_err(directory_error)?
            .filter(|invitation| invitation.space_id == space.id)
            .ok_or_else(|| SpaceDirectoryError::not_found("no such invitation"))?;
        let role = self
            .cp
            .spaces()
            .space_role(space.id, caller.id)
            .await
            .map_err(directory_error)?;
        let can_manage = invitation.created_by == caller.id
            || matches!(role.as_deref(), Some("owner" | "admin"));
        if !can_manage {
            return Err(SpaceDirectoryError::forbidden(
                "only the invitation creator or a Space Owner or Admin can copy this link",
            ));
        }
        if invitation.status(Timestamp::now().as_microseconds())
            != super::SpaceInvitationStatus::Pending
        {
            return Err(SpaceDirectoryError::new(
                axum::http::StatusCode::CONFLICT,
                "invitation_not_pending",
                "the invitation is no longer pending",
            ));
        }
        if invitation.kind != super::SpaceInvitationKind::Link {
            return Err(SpaceDirectoryError::new(
                axum::http::StatusCode::CONFLICT,
                "invitation_not_link",
                "a direct invitation has no shareable link",
            ));
        }
        let Some(stored_hash) = self
            .cp
            .spaces()
            .space_invitation_token_hash(invitation.id)
            .await
            .map_err(directory_error)?
        else {
            return Err(SpaceDirectoryError::new(
                axum::http::StatusCode::CONFLICT,
                "invitation_not_link",
                "the invitation has no shareable link",
            ));
        };
        let derived = self
            .cp
            .sealer()
            .space_invitation_token(invitation.id)
            .map_err(directory_error)?;
        if store::hash_token(&derived) != stored_hash {
            return Err(SpaceDirectoryError::new(
                axum::http::StatusCode::CONFLICT,
                "invitation_url_unavailable",
                "the invitation link cannot be reissued",
            ));
        }
        Ok(format!(
            "{}/space-invite#{derived}",
            self.cp.sharing_origin()
        ))
    }

    /// Translates one local User id to a Host Account in this Space only.
    async fn directory_target(
        &self,
        space_id: Id,
        local_user_id: Id,
    ) -> Result<Id, SpaceDirectoryError> {
        for (member, local_id, _) in self.directory_mappings(space_id).await? {
            if local_id == local_user_id {
                return Ok(member.account_id);
            }
        }
        Err(SpaceDirectoryError::not_found("no such Member"))
    }

    /// Returns joined Host Members with their Space-local Account ids and
    /// display names using one `delegated_accounts` read instead of N+1 lookups.
    /// Host Accounts without a local Membership are deliberately absent.
    async fn directory_mappings(
        &self,
        space_id: Id,
    ) -> Result<Vec<(super::HostSpaceMember, Id, String)>, SpaceDirectoryError> {
        let members = self
            .cp
            .spaces()
            .space_members(space_id)
            .await
            .map_err(directory_error)?;
        if members.is_empty() {
            return Ok(Vec::new());
        }
        let runtime = self.spaces.read().await.get(&space_id).cloned();
        let Some(runtime) = runtime else {
            return Err(SpaceDirectoryError::unavailable(
                "the Space directory is unavailable; try again",
            ));
        };
        let delegated = runtime
            .server
            .identity
            .delegated_accounts(neha_space::server::DELEGATED_ISSUER)
            .await
            .map_err(directory_error)?;
        let local_names: std::collections::HashMap<Id, String> = runtime
            .server
            .state
            .read()
            .map_err(|_| {
                SpaceDirectoryError::unavailable("the Space directory is unavailable; try again")
            })?
            .users
            .iter()
            .map(|(id, user)| (*id, user.display_name.clone()))
            .collect();
        let mut mapped = Vec::with_capacity(members.len());
        for member in members {
            let computed_subject;
            let subject = match member.subject.as_deref() {
                Some(subject) => subject,
                None => {
                    computed_subject = self.cp.subject(space_id, member.account_id);
                    &computed_subject
                }
            };
            let Some(&local_id) = delegated.get(subject) else {
                continue;
            };
            let display_name = match local_names.get(&local_id) {
                Some(name) => name.clone(),
                None => match runtime
                    .server
                    .identity
                    .delegated_account(neha_space::server::DELEGATED_ISSUER, subject)
                    .await
                    .map_err(directory_error)?
                {
                    Some(account) => account.display_name,
                    None => continue,
                },
            };
            mapped.push((member, local_id, display_name));
        }
        Ok(mapped)
    }

    /// Reads the existing `account_identities` mapping without deriving ids.
    async fn directory_local_account(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<Account>, SpaceDirectoryError> {
        let runtime = self.spaces.read().await.get(&space_id).cloned();
        let Some(runtime) = runtime else {
            return Err(SpaceDirectoryError::unavailable(
                "the Space directory is unavailable; try again",
            ));
        };
        runtime
            .server
            .identity
            .delegated_account(
                neha_space::server::DELEGATED_ISSUER,
                &self.cp.subject(space_id, account_id),
            )
            .await
            .map_err(directory_error)
    }

    /// Marks that connected clients need an authoritative invitation refresh.
    fn mark_invitation_refresh(&self, space_id: Id) {
        if let Ok(mut pending) = self.invitation_refreshes.lock() {
            pending.insert(space_id);
        }
    }

    /// Appends the secret-free change Event after the Control Plane commits.
    /// A lost append changes no invitation and the next runtime open converges
    /// the view, so it does not turn a committed create into a retry that would
    /// make a second invitation.
    pub(super) async fn record_invitation_changed(&self, space_id: Id, caller: Id, command: &str) {
        let Some(runtime) = self.spaces.read().await.get(&space_id).cloned() else {
            self.mark_invitation_refresh(space_id);
            if self.placement.is_cluster() {
                // The state is already committed. A remote Owner receives a
                // secret-free refresh through the same retryable control path
                // as Session and Membership notifications.
                let _ = self
                    .deliver_control(super::control::ControlRequest::InvitationRefresh { space_id })
                    .await;
            }
            return;
        };
        // A recipient outside the Space has no local User to author the
        // notice, so the Space Owner authors it on their behalf.
        let local = match self.directory_local_account(space_id, caller).await {
            Ok(Some(local)) => Some(local),
            _ => match self.cp.spaces().space(space_id).await {
                Ok(Some(space)) => self
                    .directory_local_account(space_id, space.owner_account_id)
                    .await
                    .ok()
                    .flatten(),
                _ => None,
            },
        };
        let Some(local) = local else {
            self.mark_invitation_refresh(space_id);
            return;
        };
        // Bind the Space's projected record locally: this is the Space
        // projection, not the Control Plane's raw Host store.
        let record = &runtime.server.store;
        let appended = record
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                command.to_owned(),
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(local.id),
                    serde_json::json!({}),
                )],
            ))
            .await;
        if let Err(error) = appended {
            self.mark_invitation_refresh(space_id);
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.invitation_event_pending",
                space = %space_id,
                error = %error,
                "the invitation committed; its Record notification will converge"
            )
        }
    }

    /// Emits an idempotent refetch notice whenever a Space runtime opens.
    /// The Event names no invitation, so repeating it after a lost append is
    /// harmless; Members and Invitations GETs always read the Control Plane.
    pub(super) async fn refresh_invitations_on_open(
        &self,
        space_id: Id,
        server: &Arc<neha_space::server::SpaceServer>,
    ) {
        if let Ok(mut pending) = self.invitation_refreshes.lock() {
            pending.remove(&space_id);
        }
        let Ok(Some(owner)) = server.identity.owner_account().await else {
            self.mark_invitation_refresh(space_id);
            return;
        };
        // Bind the Space's projected record locally: this is the Space
        // projection, not the Control Plane's raw Host store.
        let record = &server.store;
        let appended = record
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                format!("space-invitation-refresh:{}", Id::new()),
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(owner.id),
                    serde_json::json!({}),
                )],
            ))
            .await;
        if let Err(error) = appended {
            self.mark_invitation_refresh(space_id);
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.invitation_refresh_pending",
                space = %space_id,
                error = %error,
                "the runtime opened; its invitation refresh will retry on the next open"
            );
        }
    }
}

impl SpaceDirectory for HostingDirectory {
    fn space_members<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryMember>, SpaceDirectoryError>> {
        Box::pin(async move {
            // `directory_caller` already reconciled the directory and verified
            // the caller's live Membership in this active Space.
            let (space, _caller) = self.directory_caller(space_id, caller_session).await?;
            Ok(self
                .directory_mappings(space.id)
                .await?
                .into_iter()
                .map(|(member, local_id, display_name)| SpaceDirectoryMember {
                    local_user_id: local_id,
                    account_id: member.account_id,
                    display_name,
                    email: member.email,
                    username: member.username,
                    is_owner: member.role == "owner",
                    is_operator: member.is_operator,
                    has_authenticator: member.has_authenticator,
                    role: member.role,
                    joined_at: member.joined_at,
                })
                .collect())
        })
    }

    fn remove_impact<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            let target = self.directory_target(space.id, local_user_id).await?;
            Hosting::remove_impact(&self.0, &caller, space.id, target)
                .await
                .map_err(directory_error)
        })
    }

    fn remove_member<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            let target = self.directory_target(space.id, local_user_id).await?;
            Hosting::remove_space_member(&self.0, &caller, space.id, target)
                .await
                .map_err(directory_error)
        })
    }

    fn leave_impact<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            Hosting::leave_impact(&self.0, &caller, space.id)
                .await
                .map_err(directory_error)
        })
    }

    fn leave_space<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            Hosting::leave_space(&self.0, &caller, space.id)
                .await
                .map_err(directory_error)
        })
    }

    fn invitations<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryInvitation>, SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            let summaries = self
                .cp
                .list_space_invitations(&caller, space.id)
                .await
                .map_err(directory_error)?;
            let mut invitations = Vec::with_capacity(summaries.len());
            for summary in summaries {
                let (landing_kind, landing_id, landing_title) = self
                    .landing_fields(space.id, summary.landing_kind, summary.landing_id)
                    .await;
                invitations.push(SpaceDirectoryInvitation {
                    id: summary.id,
                    created_at: summary.created_at,
                    expires_at: summary.expires_at,
                    status: invitation_status(summary.status).to_owned(),
                    label: summary.label,
                    max_uses: summary.max_uses,
                    use_count: summary.use_count,
                    kind: invitation_kind(summary.kind).to_owned(),
                    recipient: summary.recipient,
                    landing_kind,
                    landing_id,
                    landing_title,
                    can_manage: true,
                });
            }
            Ok(invitations)
        })
    }

    fn create_invitation<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        label: Option<&'a str>,
        max_uses: u32,
        recipient: Option<&'a str>,
        landing_kind: Option<&'a str>,
        landing_id: Option<Id>,
        request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitationCreated, SpaceDirectoryError>> {
        Box::pin(async move {
            let (landing_kind, landing_id) = validate_landing_pair(landing_kind, landing_id)?;
            if recipient.is_some() && landing_kind.is_some() {
                return Err(SpaceDirectoryError::invalid(
                    "a direct invitation cannot carry a landing target",
                ));
            }
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            let (url, invitation) = match recipient {
                Some(recipient) => (
                    None,
                    self.cp
                        .create_direct_space_invitation_idempotent(
                            &caller, space.id, label, recipient, request_id,
                        )
                        .await
                        .map_err(directory_error)?,
                ),
                None => self
                    .cp
                    .create_space_invitation_idempotent(
                        &caller,
                        space.id,
                        label,
                        max_uses,
                        landing_kind,
                        landing_id,
                        request_id,
                    )
                    .await
                    .map_err(directory_error)?,
            };
            let invitation = self.directory_invitation(space.id, invitation, true).await;
            Ok(SpaceDirectoryInvitationCreated { url, invitation })
        })
    }

    fn invitation_status<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        invitation_id: Id,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitation, SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            let invitation = self
                .cp
                .spaces()
                .space_invitation_by_id(invitation_id)
                .await
                .map_err(directory_error)?
                .filter(|invitation| invitation.space_id == space.id)
                .ok_or_else(|| SpaceDirectoryError::not_found("no such invitation"))?;
            let role = self
                .cp
                .spaces()
                .space_role(space.id, caller.id)
                .await
                .map_err(directory_error)?;
            let can_manage = invitation.created_by == caller.id
                || matches!(role.as_deref(), Some("owner" | "admin"));
            Ok(self
                .directory_invitation(space.id, invitation, can_manage)
                .await)
        })
    }

    fn invitation_url<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        invitation_id: Id,
    ) -> BoxFuture<'a, Result<String, SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            self.invitation_url_for_caller(&space, &caller, invitation_id)
                .await
        })
    }

    fn create_invitation_for_subject<'a>(
        &'a self,
        space_id: &'a str,
        caller_subject: &'a str,
        label: Option<&'a str>,
        max_uses: u32,
        landing_kind: Option<&'a str>,
        landing_id: Option<Id>,
        request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitation, SpaceDirectoryError>> {
        Box::pin(async move {
            let (landing_kind, landing_id) = validate_landing_pair(landing_kind, landing_id)?;
            let (space, caller) = self
                .directory_subject_caller(space_id, caller_subject)
                .await?;
            let (_url, invitation) = self
                .cp
                .create_space_invitation_idempotent(
                    &caller,
                    space.id,
                    label,
                    max_uses,
                    landing_kind,
                    landing_id,
                    request_id,
                )
                .await
                .map_err(directory_error)?;
            Ok(self.directory_invitation(space.id, invitation, true).await)
        })
    }

    fn invitation_url_for_subject<'a>(
        &'a self,
        space_id: &'a str,
        caller_subject: &'a str,
        invitation_id: Id,
    ) -> BoxFuture<'a, Result<String, SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self
                .directory_subject_caller(space_id, caller_subject)
                .await?;
            self.invitation_url_for_caller(&space, &caller, invitation_id)
                .await
        })
    }

    fn received_invitation_count<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<u32, SpaceDirectoryError>> {
        Box::pin(async move {
            let (_space, caller) = self.directory_caller(space_id, caller_session).await?;
            Ok(self.cp.received_space_invitation_count(&caller).await)
        })
    }

    fn revoke_invitation<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        invitation_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            match self
                .cp
                .revoke_space_invitation(&caller, space.id, invitation_id)
                .await
            {
                Ok(()) => Ok(()),
                Err(HostingError::Host(super::HostError::InvitationNotPending)) => {
                    let revoked = self
                        .cp
                        .spaces()
                        .list_space_invitations(space.id)
                        .await
                        .map_err(directory_error)?
                        .into_iter()
                        .any(|invitation| {
                            invitation.id == invitation_id
                                && matches!(
                                    invitation.status,
                                    super::SpaceInvitationStatus::Revoked
                                )
                        });
                    if !revoked {
                        return Err(SpaceDirectoryError::new(
                            axum::http::StatusCode::CONFLICT,
                            "invitation_not_pending",
                            "the invitation is no longer pending",
                        ));
                    }
                    self.record_invitation_changed(
                        space.id,
                        caller.id,
                        &format!("space-invitation-revoke:{invitation_id}"),
                    )
                    .await;
                    Ok(())
                }
                Err(error) => Err(directory_error(error)),
            }
        })
    }

    fn sync_record_directory<'a>(
        &'a self,
        space_id: &'a str,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async move {
            let space_id = parse_space(space_id)?;
            self.sync_space_id(space_id).await.map_err(|error| {
                self.mark_directory_sync_pending(space_id);
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.directory_sync_failed",
                    space = %space_id,
                    error = %error,
                    "the Record committed; its directory sync will retry in the background"
                );
                SpaceDirectoryError::unavailable(
                    "the Space directory sync failed; retry the command",
                )
            })
        })
    }

    fn lock_space_transfer<'a>(
        &'a self,
        space_id: &'a str,
    ) -> BoxFuture<'a, Result<SpaceTransferLock, SpaceDirectoryError>> {
        Box::pin(async move {
            let space_id = parse_space(space_id)?;
            let serial = self.transfer_lock(space_id).await.lock_owned().await;
            let lock = self
                .cp
                .spaces()
                .lock_transfer(space_id)
                .await
                .map_err(directory_error)?;
            Ok(SpaceTransferLock::new(HostingTransferGuard {
                space_id,
                _serial: serial,
                lock,
            }))
        })
    }

    fn sync_record_directory_locked<'a>(
        &'a self,
        space_id: &'a str,
        lock: SpaceTransferLock,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async move {
            let space_id = parse_space(space_id)?;
            let guard = lock.into_inner::<HostingTransferGuard>().map_err(|_| {
                SpaceDirectoryError::unavailable(
                    "the Space transfer lock is unavailable; retry the command",
                )
            })?;
            if guard.space_id != space_id {
                return Err(SpaceDirectoryError::unavailable(
                    "the Space transfer lock does not match this Space",
                ));
            }
            let result = self
                .sync_space_id_with_transfer_lock(space_id, guard.lock)
                .await
                .map_err(|error| {
                    self.mark_directory_sync_pending(space_id);
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.directory_sync_failed",
                        space = %space_id,
                        error = %error,
                        "the Record committed; its directory sync will retry in the background"
                    );
                    SpaceDirectoryError::unavailable(
                        "the Space directory sync failed; retry the command",
                    )
                });
            drop(guard._serial);
            result
        })
    }

    fn rename_space<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        name: &'a str,
    ) -> BoxFuture<'a, Result<String, SpaceDirectoryError>> {
        Box::pin(async move {
            let (space, caller) = self.directory_caller(space_id, caller_session).await?;
            if space.owner_account_id != caller.id {
                return Err(SpaceDirectoryError::forbidden(
                    "only the Space Owner renames a Space",
                ));
            }
            Hosting::rename_space(&self.0, &caller, space.id, name)
                .await
                .map_err(directory_error)?;
            Ok(name.trim().to_owned())
        })
    }

    fn caller_is_operator<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<Option<bool>, SpaceDirectoryError>> {
        Box::pin(async move {
            let space_id = parse_space(space_id)?;
            let account_id = match self
                .cp
                .sessions()
                .host_session_account(space_id, caller_session)
                .await
                .map_err(directory_error)?
            {
                Some(id) => id,
                None => match self
                    .cp
                    .sessions()
                    .space_session_account(space_id, caller_session)
                    .await
                    .map_err(directory_error)?
                {
                    Some(id) => id,
                    None => return Ok(None),
                },
            };
            let Some(account) = self
                .cp
                .accounts()
                .account(account_id)
                .await
                .map_err(directory_error)?
                .filter(|account| account.status == "active")
            else {
                return Ok(None);
            };
            Ok(Some(account.is_operator))
        })
    }
}

struct HostingTransferGuard {
    space_id: Id,
    _serial: tokio::sync::OwnedMutexGuard<()>,
    lock: super::store::HostSpaceTransferLock,
}

fn parse_space(space_id: &str) -> Result<Id, SpaceDirectoryError> {
    space_id
        .parse()
        .map_err(|_| SpaceDirectoryError::not_found("no such Space"))
}

/// Validates that a landing target is either absent or a Board/Group/Bot pair.
fn validate_landing_pair(
    landing_kind: Option<&str>,
    landing_id: Option<Id>,
) -> Result<(Option<&str>, Option<Id>), SpaceDirectoryError> {
    match (landing_kind, landing_id) {
        (None, None) => Ok((None, None)),
        (Some(kind @ ("board" | "group" | "bot")), Some(id)) => Ok((Some(kind), Some(id))),
        _ => Err(SpaceDirectoryError::invalid(
            "the landing target must be a Board, Group, or Bot pair",
        )),
    }
}

fn invitation_status(status: super::SpaceInvitationStatus) -> &'static str {
    match status {
        super::SpaceInvitationStatus::Pending => "pending",
        super::SpaceInvitationStatus::Used => "used",
        super::SpaceInvitationStatus::Expired => "expired",
        super::SpaceInvitationStatus::Revoked => "revoked",
        super::SpaceInvitationStatus::Declined => "declined",
    }
}

fn invitation_kind(kind: super::SpaceInvitationKind) -> &'static str {
    match kind {
        super::SpaceInvitationKind::Link => "link",
        super::SpaceInvitationKind::Direct => "direct",
    }
}

fn directory_error(error: impl Into<HostingError>) -> SpaceDirectoryError {
    let error = error.into();
    match error {
        HostingError::NotFound(message) => SpaceDirectoryError::not_found(message),
        HostingError::Unauthorized(message) => SpaceDirectoryError::unauthorized(message),
        HostingError::Forbidden(message) => SpaceDirectoryError::forbidden(message),
        HostingError::Host(super::HostError::SpaceOwnerCannotLeave) => {
            SpaceDirectoryError::forbidden("the Space Owner cannot leave")
        }
        HostingError::Host(super::HostError::InvitationNotPending) => SpaceDirectoryError::new(
            axum::http::StatusCode::CONFLICT,
            "invitation_not_pending",
            "the invitation is no longer pending",
        ),
        HostingError::Host(super::HostError::InvitationAlreadyPending) => SpaceDirectoryError::new(
            axum::http::StatusCode::CONFLICT,
            "invitation_already_pending",
            "an invitation for that recipient is already pending",
        ),
        HostingError::Host(super::HostError::RecipientAlreadyMember)
        | HostingError::RecipientAlreadyMember => SpaceDirectoryError::new(
            axum::http::StatusCode::CONFLICT,
            "already_member",
            "that Account is already a Member of this Space",
        ),
        HostingError::Host(super::HostError::InvitationLimitReached)
        | HostingError::InvitationLimitReached => SpaceDirectoryError::new(
            axum::http::StatusCode::CONFLICT,
            "invitation_limit_reached",
            "this Space already has the maximum number of pending direct invitations",
        ),
        HostingError::DirectInvitationsUnavailable => SpaceDirectoryError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "direct_invitations_unavailable",
            "direct invitations are not available on this deployment",
        ),
        HostingError::EmailUnverified => SpaceDirectoryError::new(
            axum::http::StatusCode::FORBIDDEN,
            "email_unverified",
            "verify your email address before opening Space invitations",
        ),
        HostingError::Host(super::HostError::Invitation(message)) => {
            SpaceDirectoryError::invalid(message)
        }
        HostingError::Host(super::HostError::Invalid(message)) => {
            SpaceDirectoryError::invalid(message)
        }
        HostingError::CleanupPending => SpaceDirectoryError::cleanup_pending(
            "you have left this Space; cleanup will finish in the background",
        ),
        HostingError::MemberRemovalCleanupPending => SpaceDirectoryError::cleanup_pending(
            "the member was removed; cleanup will finish in the background",
        ),
        HostingError::DirectoryUnavailable => {
            SpaceDirectoryError::unavailable("the Space directory is unavailable; try again")
        }
        HostingError::SpaceRefused { .. } => SpaceDirectoryError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "space_store_refused",
            "the Space cannot be opened safely; restore it from a backup",
        ),
        HostingError::Unavailable(ref message) => {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.directory_unavailable",
                error = %message,
                "a Space Settings dependency is unavailable"
            );
            SpaceDirectoryError::unavailable("the Space directory is unavailable; try again")
        }
        HostingError::Message(message) => SpaceDirectoryError::invalid(message),
        other => {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.directory_failed",
                error = %other,
                "a Space Settings directory request failed"
            );
            SpaceDirectoryError::new(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "the deployment hit an internal error",
            )
        }
    }
}
