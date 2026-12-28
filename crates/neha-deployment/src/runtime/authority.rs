//! Control Plane session authority and SpaceControl seam adapters implemented
//! by [`DeploymentRuntime`].

use std::sync::Arc;

use neha::id::Id;
use neha_space::server::{DelegatedIdentity, DelegatedSignIn, SessionAuthority};

use neha_host::control_plane::seam::{self, SpaceControl};
use neha_host::types::HostingError;

use super::*;

/// Chooses the `relay_url` a Space advertises: an explicit Local push relay
/// URL wins for Local deployments, otherwise the Host advertises its own relay.
fn select_push_relay_url(
    deployment: neha::deployment::DeploymentMode,
    local_push_relay_url: Option<&str>,
    host_public: Option<String>,
) -> Option<String> {
    if deployment == neha::deployment::DeploymentMode::Local
        && let Some(url) = local_push_relay_url
    {
        return Some(url.to_owned());
    }
    host_public
}

impl SessionAuthority for DeploymentRuntime {
    fn push_relay_url<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            let host_public = neha_host::control_plane::push_relay::public_relay_url(&self.cp);
            Ok(select_push_relay_url(
                self.cp.proxy.deployment(),
                self.local_push_relay_url.as_deref(),
                host_public,
            ))
        })
    }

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

    /// The Space page answers from the Control Plane's distribution plan, so a
    /// Subdomain Space offers exactly what the Console does.
    fn client_downloads<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<
        'a,
        Result<Option<neha::client_downloads::ClientDownloadsConfig>, String>,
    > {
        Box::pin(async move {
            // A Space page is reached from wherever the reader is. The download
            // links must name an origin a browser other than this machine can
            // use, so a Dual-Origin Local Deployment hands out its external
            // HTTPS origin rather than its loopback listener.
            let origin = self.cp.sharing_origin();
            Ok(self
                .cp
                .client_downloads()
                .config_for_async(&origin, self.cp.external_origin())
                .await)
        })
    }

    fn client_downloads_disabled<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<bool>, String>> {
        Box::pin(async move { Ok(self.cp.client_downloads().is_off().then_some(true)) })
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
            let token_hash = store::hash_token(token);
            // A Space subdomain credential is resolved by one JOIN that proves
            // the Space credential, its root Host Session, the Account, the
            // active Space, and the live Membership together. SingleOrigin
            // never accepts a derived Space credential, so only Subdomain
            // tries this first; a native bearer token misses it and falls
            // through to the Host Session path below.
            if !self.cp.single_origin()
                && let Some(resolved) = self
                    .cp
                    .store()
                    .resolve_space_session_full(space, &token_hash)
                    .await
                    .map_err(|error| error.to_string())?
            {
                if self.placement.is_cluster() {
                    self.ensure_cluster_identity(
                        space,
                        resolved.account.id,
                        &resolved.account.display_name,
                    )
                    .await
                    .map_err(|error| error.to_string())?;
                }
                return Ok(Some(DelegatedIdentity {
                    host_account_id: resolved.account.id,
                    subject: self.cp.subject(space, resolved.account.id),
                    display_name: resolved.account.display_name,
                    host_session_id: resolved.session.id,
                    kind: resolved.session.kind,
                    name: resolved.session.name,
                    created_at: resolved.session.created_at,
                    last_seen: resolved.session.last_seen,
                    credential_source:
                        neha_space::identity::DelegatedCredentialSource::SpaceSession,
                }));
            }
            // Native clients keep one Host Session and send it to both planes.
            // Browsers on Space subdomains still use the one-use /__auth
            // handoff below, so their Origin and cookie isolation is unchanged.
            if let Some((account, session)) = self
                .cp
                .store()
                .authenticate(&token_hash)
                .await
                .map_err(|error| error.to_string())?
            {
                let Some(space) = self
                    .cp
                    .store()
                    .space(space)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(None);
                };
                if space.status != SpaceStatus::Active
                    || space.deleted_at.is_some()
                    || self
                        .cp
                        .store()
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
            Ok(None)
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
                .store()
                .consume_handoff(&hash, space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if !self
                .cp
                .store()
                .session_active(handoff.host_session_id)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(None);
            }
            let Some(space) = self
                .cp
                .store()
                .space(space)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(None);
            };
            if space.status != SpaceStatus::Active
                || self
                    .cp
                    .store()
                    .space_membership(space.id, handoff.account_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .is_none()
            {
                return Ok(None);
            }
            let Some(account) = self
                .cp
                .store()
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
                .store()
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
                .store()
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
                    .store()
                    .live_space_sessions_for_account(space_id, account_id)
                    .await
                    .map_err(|error| error.to_string());
            }
            let sessions = self
                .cp
                .store()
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
                    .store()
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
                .store()
                .space_member_accounts(space_id)
                .await
                .map_err(|error| error.to_string())?
            {
                sessions.extend(
                    self.cp
                        .store()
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
                    .store()
                    .host_session_account(space_id, host_session_id)
                    .await
                    .map_err(|error| error.to_string())?,
                neha_space::identity::DelegatedCredentialSource::SpaceSession => self
                    .cp
                    .store()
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
                .store()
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
                .store()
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
                .store()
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
                .store()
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
                .store()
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
                .store()
                .spaces_by_subject(subject)
                .await
                .map_err(|error| error.to_string())?
                .into_iter()
                .find(|(space_id, account_id)| self.cp.subject(*space_id, *account_id) == subject)
                .map(|(_, account_id)| account_id);
            if account.is_none() {
                let unbackfilled = self
                    .cp
                    .store()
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
                    .store()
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
                .store()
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use neha::id::Id;
    use neha_host::store::{HostAccount, HostSession, HostSpace, HostStore, hash_token};
    use neha_space::config::{DeploymentMode, DeploymentPolicy, Storage};
    use tempfile::tempdir;

    use super::*;

    const DOMAIN: &str = "neha.example.com";

    fn subdomain_config(root: &Path) -> Config {
        Config {
            root: root.to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: format!("https://{DOMAIN}"),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        }
    }

    struct Fixture {
        _directory: tempfile::TempDir,
        hosting: Arc<DeploymentRuntime>,
        space: HostSpace,
        member: HostAccount,
        session: HostSession,
        host_token: String,
        space_token: String,
    }

    async fn subdomain_fixture() -> Fixture {
        let directory = tempdir().expect("a temp directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a Host store");
        let policy = DeploymentPolicy::resolve(
            DeploymentMode::Standalone,
            true,
            Some(DOMAIN),
            false,
            false,
            None,
        )
        .expect("a Subdomain policy");
        let hosting = DeploymentRuntime::for_test_with_policy(
            subdomain_config(directory.path()),
            store,
            policy,
        );
        let owner = hosting
            .cp
            .store()
            .create_account("owner@example.com", "Owner", "unused", true, 2)
            .await
            .expect("the Owner Account");
        let member = hosting
            .cp
            .store()
            .create_account("member@example.com", "Member", "unused", false, 2)
            .await
            .expect("the Member Account");
        let space = hosting
            .cp
            .store()
            .insert_space(Id::new(), "delegated-auth", "Delegated Auth", owner.id)
            .await
            .expect("the Space row");
        hosting
            .cp
            .spaces()
            .activate_space(space.id)
            .await
            .expect("an active Space");
        hosting
            .cp
            .spaces()
            .add_space_member(space.id, member.id)
            .await
            .expect("the Membership");
        let host_token = "native-bearer-token".to_owned();
        let session = hosting
            .cp
            .store()
            .create_session(member.id, "browser", "Web", &hash_token(&host_token))
            .await
            .expect("the Host Session");
        let space_token = hosting
            .cp
            .store()
            .issue_space_session(space.id, member.id, session.id)
            .await
            .expect("the Space credential");
        Fixture {
            _directory: directory,
            hosting,
            space,
            member,
            session,
            host_token,
            space_token,
        }
    }

    /// A browser cookie on a Space subdomain resolves in one HostStore read;
    /// a native bearer token misses that query and falls back to the Host
    /// Session path. Neither result is cached across calls.
    #[tokio::test]
    async fn delegated_token_resolution_uses_one_query_and_falls_back_for_native_tokens() {
        let fixture = subdomain_fixture().await;
        let space_id = fixture.space.id.to_string();

        fixture.hosting.cp.store().reset_read_count_for_test();
        let browser = fixture
            .hosting
            .resolve_token(&space_id, &fixture.space_token)
            .await
            .expect("browser resolution")
            .expect("a live Space credential");
        assert_eq!(
            browser.credential_source,
            neha_space::identity::DelegatedCredentialSource::SpaceSession
        );
        assert_eq!(browser.host_account_id, fixture.member.id);
        assert_eq!(browser.host_session_id, fixture.session.id);
        assert_eq!(
            fixture.hosting.cp.store().read_count_for_test(),
            1,
            "the browser cookie path must resolve with one JOIN query"
        );

        fixture.hosting.cp.store().reset_read_count_for_test();
        let native = fixture
            .hosting
            .resolve_token(&space_id, &fixture.host_token)
            .await
            .expect("native resolution")
            .expect("a live Host Session");
        assert_eq!(
            native.credential_source,
            neha_space::identity::DelegatedCredentialSource::HostSession
        );
        assert_eq!(native.host_account_id, fixture.member.id);
        assert_eq!(
            fixture.hosting.cp.store().read_count_for_test(),
            4,
            "a native bearer token misses the Space query, then authenticates, reads its Space, and checks Membership"
        );
    }

    /// Revocation, Membership departure, a disabled Space, and a disabled
    /// Account each fail closed immediately; authorization is never cached.
    #[tokio::test]
    async fn delegated_token_resolution_fails_closed_on_every_revocation() {
        let fixture = subdomain_fixture().await;
        let space_id = fixture.space.id.to_string();
        let store = fixture.hosting.cp.store();

        // A token issued for another Space is not accepted here.
        let other_space = Id::new();
        store
            .insert_space(other_space, "other-space", "Other", fixture.member.id)
            .await
            .expect("another Space row");
        store
            .activate_space(other_space)
            .await
            .expect("the other Space active");
        let other_token = store
            .issue_space_session(other_space, fixture.member.id, fixture.session.id)
            .await
            .expect("a credential for another Space");
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &other_token)
                .await
                .expect("cross-Space resolution")
                .is_none(),
            "a Space credential only resolves for its own Space"
        );

        // Revoking the Space credential takes effect on the next call.
        store
            .revoke_space_session(fixture.space.id, fixture.session.id)
            .await
            .expect("revoke the Space credential");
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &fixture.space_token)
                .await
                .expect("revoked resolution")
                .is_none()
        );

        // A disabled Space refuses a still-live credential until restored.
        store
            .set_space_status(fixture.space.id, SpaceStatus::Disabled)
            .await
            .expect("disable the Space");
        let live_token = store
            .issue_space_session(fixture.space.id, fixture.member.id, fixture.session.id)
            .await
            .expect("a live credential");
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &live_token)
                .await
                .expect("disabled Space resolution")
                .is_none()
        );
        store
            .set_space_status(fixture.space.id, SpaceStatus::Active)
            .await
            .expect("restore the Space");
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &live_token)
                .await
                .expect("restored Space resolution")
                .is_some()
        );

        // A disabled Account fails closed while its credential, root Session,
        // and Membership are all still live.
        assert!(
            store
                .set_account_status(fixture.member.id, "disabled")
                .await
                .expect("disable the Account")
        );
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &live_token)
                .await
                .expect("disabled Account resolution")
                .is_none()
        );
        assert!(
            store
                .set_account_status(fixture.member.id, "active")
                .await
                .expect("restore the Account")
        );
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &live_token)
                .await
                .expect("restored Account resolution")
                .is_some()
        );

        // Removing the Membership ends the credential's admission.
        store
            .remove_space_member(fixture.space.id, fixture.member.id)
            .await
            .expect("remove the Member");
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &live_token)
                .await
                .expect("departed Member resolution")
                .is_none()
        );

        // A departed Member's still-live root Host Session is refused by the
        // HostSession path as well, because the Space check reads Membership.
        assert!(
            fixture
                .hosting
                .resolve_token(&space_id, &fixture.host_token)
                .await
                .expect("departed Member bearer resolution")
                .is_none()
        );
    }
    #[test]
    fn local_custom_push_relay_url_wins_for_local_deployments() {
        use neha::deployment::DeploymentMode as SharedMode;
        assert_eq!(
            select_push_relay_url(
                SharedMode::Local,
                Some("https://relay.example.com/api/push-relay"),
                Some("https://host.example.com/api/push-relay".to_owned()),
            ),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            select_push_relay_url(
                SharedMode::Local,
                Some("https://relay.example.com/api/push-relay"),
                None,
            ),
            Some("https://relay.example.com/api/push-relay".to_owned())
        );
        assert_eq!(
            select_push_relay_url(
                SharedMode::Standalone,
                Some("https://relay.example.com/api/push-relay"),
                Some("https://host.example.com/api/push-relay".to_owned()),
            ),
            Some("https://host.example.com/api/push-relay".to_owned())
        );
        assert_eq!(select_push_relay_url(SharedMode::Local, None, None), None);
    }
}
