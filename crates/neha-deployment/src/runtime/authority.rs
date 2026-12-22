//! Control Plane session authority and SpaceControl seam adapters implemented
//! by [`DeploymentRuntime`].

use std::sync::Arc;

use neha::id::Id;
use neha_space::server::{DelegatedIdentity, DelegatedSignIn, SessionAuthority};

use neha_host::control_plane::seam::{self, SpaceControl};
use neha_host::types::HostingError;

use super::*;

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

    fn direct_invitations_enabled<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move { Ok(self.cp.direct_space_invitations_enabled().await) })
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
                if self.placement.is_cluster() {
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
            if self.placement.is_cluster() {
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
            if self.placement.is_cluster() {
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
    pub(crate) fn install_space_control(self: &Arc<Self>) {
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

    fn ensure_default_space_named<'a>(
        &'a self,
        account: &'a HostAccount,
        requested_name: Option<&'a str>,
    ) -> seam::BoxFuture<'a, Result<HostSpace, HostingError>> {
        Box::pin(async move {
            self.upgrade()?
                .ensure_default_space_named(account, requested_name)
                .await
        })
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

    #[allow(clippy::too_many_arguments)]
    fn enter_space_from_invitation<'a>(
        &'a self,
        account: &'a HostAccount,
        session: &'a HostSession,
        space_id: Id,
        display_name: Option<&'a str>,
        invitation_id: Option<Id>,
        landing_kind: Option<&'a str>,
        landing_id: Option<Id>,
        inviter_subject: Option<&'a str>,
    ) -> seam::BoxFuture<'a, Result<String, HostingError>> {
        Box::pin(async move {
            self.upgrade()?
                .enter_space_from_invitation(
                    account,
                    session,
                    space_id,
                    display_name,
                    invitation_id,
                    landing_kind,
                    landing_id,
                    inviter_subject,
                )
                .await
        })
    }

    fn invitation_landing_title<'a>(
        &'a self,
        space_id: Id,
        landing_kind: &'a str,
        landing_id: Id,
    ) -> seam::BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            match self.0.upgrade() {
                Some(runtime) => {
                    runtime
                        .landing_title(space_id, landing_kind, landing_id)
                        .await
                }
                None => None,
            }
        })
    }

    fn ensure_space_open<'a>(
        &'a self,
        address: &'a str,
    ) -> seam::BoxFuture<'a, Result<(), HostingError>> {
        Box::pin(async move {
            let runtime = self.upgrade()?;
            if runtime.placement.is_cluster() {
                return Ok(());
            }
            runtime.space(address).await.map(|_| ()).map_err(|status| {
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

    fn notify_compute_policy_changed<'a>(&'a self, space_ids: &'a [Id]) -> seam::BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Some(runtime) = self.0.upgrade() {
                runtime.notify_compute_policy_changed(space_ids).await;
            }
        })
    }
}
