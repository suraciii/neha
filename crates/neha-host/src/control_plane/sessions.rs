//! The Control Plane's Host Session authority: sign-in, Space credentials,
//! handoffs, and Account-wide revocation.
//!
//! The Deployment runtime authenticates and revokes through [`HostSessions`];
//! the raw [`HostStore`](super::store::HostStore) stays inside `neha-host`.

use neha::id::Id;

use super::ControlPlane;
use super::store::{
    Handoff, HostAccount, HostError, HostSession, HostSpace, HostStore, ResolvedSpaceSession,
    SessionRevocation, SpaceStatus,
};

/// Which credential form admitted a Space identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceCredentialKind {
    /// A root Host Session presented to a Space.
    HostSession,
    /// A derived Space credential issued for a Host Session.
    SpaceSession,
}

/// The live Account, Session, Membership, and credential form that admit one
/// Space identity.
pub struct ResolvedSpaceCredential {
    /// The live Account, Host Session, and cached Host directory role.
    pub resolved: ResolvedSpaceSession,
    /// The credential form that admitted it.
    pub kind: SpaceCredentialKind,
}

/// One verified handoff exchange before its Space credential is issued.
///
/// A Cluster deployment provisions the Space-local identity between
/// verification and issue, so the exchange stays two explicit steps.
pub struct HandoffExchange {
    /// The consumed handoff row.
    pub handoff: Handoff,
    /// The active Space the handoff names.
    pub space: HostSpace,
    /// The active Account the handoff admits.
    pub account: HostAccount,
}

/// The Space credential issued for one verified handoff exchange.
pub struct HandoffSignIn {
    /// The plaintext Space credential token.
    pub token: String,
    /// The Host Session that admitted the Space credential.
    pub session: HostSession,
}

/// The Sessions one subject-addressed revocation closed, with the Spaces the
/// deployment must notify so they drop their live credentials.
pub struct SubjectRevocation {
    /// The Accounts's active Spaces when revocation committed.
    pub space_ids: Vec<Id>,
    /// The exact root Sessions and derived Space credentials removed.
    pub revoked: SessionRevocation,
}

/// The authoritative Host Session authority of one Control Plane.
pub struct HostSessions<'a> {
    control_plane: &'a ControlPlane,
}

impl<'a> HostSessions<'a> {
    pub(crate) const fn new(control_plane: &'a ControlPlane) -> Self {
        Self { control_plane }
    }

    fn store(&self) -> &'a HostStore {
        &self.control_plane.store
    }

    /// Returns the Account and Session one token hash names, when live.
    pub async fn authenticate(
        &self,
        token_hash: &[u8; 32],
    ) -> Result<Option<(HostAccount, HostSession)>, HostError> {
        self.store().authenticate(token_hash).await
    }

    /// Resolves one derived Space credential into its live Account, Session,
    /// and Membership.
    ///
    /// Unlike [`Self::resolve_space_credential`], this accepts only a derived
    /// credential and never falls back to a root Host Session; callers that
    /// already tried the root Session (the Push Relay cookie path) use it to
    /// resolve the Space cookie on its own.
    pub async fn resolve_space_session(
        &self,
        space: Id,
        token_hash: &[u8; 32],
    ) -> Result<Option<ResolvedSpaceSession>, HostError> {
        self.store()
            .resolve_space_session_full(space, token_hash)
            .await
    }

    /// Resolves the live Account, Session, and Membership one Space credential
    /// names.
    ///
    /// A Subdomain deployment accepts a derived Space credential first and
    /// falls back to the root Host Session. A single-Origin deployment has no
    /// derived credential path, so it accepts only the root Session.
    pub async fn resolve_space_credential(
        &self,
        space: Id,
        token_hash: &[u8; 32],
    ) -> Result<Option<ResolvedSpaceCredential>, HostError> {
        let derived = if self.control_plane.single_origin() {
            None
        } else {
            self.store()
                .resolve_space_session_full(space, token_hash)
                .await?
        };
        if let Some(resolved) = derived {
            return Ok(Some(ResolvedSpaceCredential {
                resolved,
                kind: SpaceCredentialKind::SpaceSession,
            }));
        }
        Ok(self
            .store()
            .resolve_host_session_full(space, token_hash)
            .await?
            .map(|resolved| ResolvedSpaceCredential {
                resolved,
                kind: SpaceCredentialKind::HostSession,
            }))
    }

    /// Consumes one handoff and verifies the Space, Account, Membership, and
    /// Host Session it admits are still live.
    ///
    /// Returns `None` for an unknown or expired code, or for any credential
    /// that ended after the handoff was minted.
    pub async fn begin_handoff_exchange(
        &self,
        code_hash: &[u8; 32],
        space: Id,
    ) -> Result<Option<HandoffExchange>, HostError> {
        let Some(handoff) = self.store().consume_handoff(code_hash, space).await? else {
            return Ok(None);
        };
        if !self.store().session_active(handoff.host_session_id).await? {
            return Ok(None);
        }
        let Some(space) = self.store().space(space).await? else {
            return Ok(None);
        };
        if space.status != SpaceStatus::Active
            || self
                .store()
                .space_membership(space.id, handoff.account_id)
                .await?
                .is_none()
        {
            return Ok(None);
        }
        let Some(account) = self.store().account(handoff.account_id).await? else {
            return Ok(None);
        };
        Ok(Some(HandoffExchange {
            handoff,
            space,
            account,
        }))
    }

    /// Issues the Space credential for one verified handoff exchange.
    ///
    /// The store rechecks the consumed handoff in the issuing transaction, so a
    /// Membership removed between the two steps still wins.
    pub async fn finish_handoff_exchange(
        &self,
        exchange: &HandoffExchange,
        code_hash: &[u8; 32],
    ) -> Result<HandoffSignIn, HostError> {
        let token = self
            .store()
            .issue_space_session_from_handoff(
                exchange.space.id,
                exchange.account.id,
                exchange.handoff.host_session_id,
                code_hash,
            )
            .await?;
        let session = self
            .store()
            .sessions_for(exchange.account.id)
            .await?
            .into_iter()
            .find(|session| session.id == exchange.handoff.host_session_id)
            .ok_or(HostError::SessionEnded)?;
        Ok(HandoffSignIn { token, session })
    }

    /// Ends every live Session of the Account one Space subject names, when
    /// `caller` still holds a live Session of that Account.
    ///
    /// The subject index is authoritative; pre-upgrade Spaces with `NULL`
    /// subjects are backfilled once and the lookup is retried even when another
    /// task won the backfill race. The returned Spaces explain which live
    /// credentials the deployment must still revoke.
    pub async fn revoke_all_for_subject(
        &self,
        subject: &str,
        caller: Id,
    ) -> Result<Option<SubjectRevocation>, HostError> {
        let Some(account) = self.account_by_subject(subject).await? else {
            return Ok(None);
        };
        let space_ids = self
            .control_plane
            .spaces()
            .account_space_ids(account)
            .await?;
        let Some(revoked) = self.store().revoke_all_for_caller(account, caller).await? else {
            return Ok(None);
        };
        Ok(Some(SubjectRevocation { space_ids, revoked }))
    }

    /// Resolves one Account through the indexed `space_members.subject`
    /// column, lazily backfilling pre-upgrade `NULL` subjects on a miss.
    async fn account_by_subject(&self, subject: &str) -> Result<Option<Id>, HostError> {
        let mut account = self
            .store()
            .spaces_by_subject(subject)
            .await?
            .into_iter()
            .find(|(space_id, account_id)| {
                self.control_plane.subject(*space_id, *account_id) == subject
            })
            .map(|(_, account_id)| account_id);
        if account.is_none() {
            let unbackfilled = self.store().spaces_with_unbackfilled_subjects().await?;
            for space_id in unbackfilled {
                let _ = self
                    .control_plane
                    .ensure_space_member_subjects(space_id)
                    .await?;
            }
            // Always retry after backfill even if this call updated 0 rows:
            // another task or Pod may have won the backfill race between our
            // miss and the `UPDATE ... WHERE subject IS NULL`.
            account = self
                .store()
                .spaces_by_subject(subject)
                .await?
                .into_iter()
                .find(|(space_id, account_id)| {
                    self.control_plane.subject(*space_id, *account_id) == subject
                })
                .map(|(_, account_id)| account_id);
        }
        Ok(account)
    }

    /// Returns every live Session of one Account, oldest first.
    pub async fn sessions_for(&self, account: Id) -> Result<Vec<HostSession>, HostError> {
        self.store().sessions_for(account).await
    }

    /// Returns whether one Host Session still admits its Account.
    pub async fn session_active(&self, session: Id) -> Result<bool, HostError> {
        self.store().session_active(session).await
    }

    /// Records use of one live Host Session, at most once a minute.
    pub async fn touch_session(&self, session: Id) -> Result<(), HostError> {
        self.store().touch_session(session).await
    }

    /// Returns the live Account a Host Session admits to one active Space.
    pub async fn host_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> Result<Option<Id>, HostError> {
        self.store()
            .host_session_account(space_id, host_session_id)
            .await
    }

    /// Returns the live Account a derived Space credential admits to one Space.
    pub async fn space_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> Result<Option<Id>, HostError> {
        self.store()
            .space_session_account(space_id, host_session_id)
            .await
    }

    /// Returns every live derived Space credential in one Space.
    pub async fn live_space_sessions(&self, space_id: Id) -> Result<Vec<(Id, Id)>, HostError> {
        self.store().live_space_sessions(space_id).await
    }

    /// Returns the live derived Space credential Host Session ids for one
    /// Account in one Space.
    pub async fn live_space_sessions_for_account(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Vec<Id>, HostError> {
        self.store()
            .live_space_sessions_for_account(space_id, account_id)
            .await
    }

    /// Stores one handoff code and the Session it will admit.
    pub async fn create_handoff(
        &self,
        code_hash: &[u8; 32],
        space: Id,
        account: Id,
        host_session: Id,
        expires_at: i64,
    ) -> Result<(), HostError> {
        self.store()
            .create_handoff(code_hash, space, account, host_session, expires_at)
            .await
    }

    /// Ends every derived credential for one Host Session in one Space,
    /// leaving the root Session and other Spaces signed in.
    pub async fn revoke_space_session(
        &self,
        space: Id,
        host_session_id: Id,
    ) -> Result<(), HostError> {
        self.store()
            .revoke_space_session(space, host_session_id)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_plane::test_support::ControlPlaneFixture;
    use crate::store::{hash_token, random_token};

    async fn space_with_owner(
        fixture: &ControlPlaneFixture,
        owner: &HostAccount,
        address: &str,
    ) -> HostSpace {
        let space = fixture
            .control
            .spaces()
            .reserve_space_in_pool(
                Id::new(),
                address,
                "Test Space",
                owner.id,
                10,
                None,
                &crate::default_compute_pool(),
            )
            .await
            .expect("the Space reservation");
        fixture
            .control
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space activation");
        space
    }

    #[tokio::test]
    async fn a_subdomain_space_accepts_a_derived_credential_before_the_root_session() {
        let fixture = ControlPlaneFixture::hosted_multi_space().await;
        let owner = fixture
            .create_account("owner@example.com", "Owner", false)
            .await;
        let space = space_with_owner(&fixture, &owner, "space-one").await;
        let host_token = random_token();
        let host_session = fixture
            .control
            .store()
            .create_session(owner.id, "browser", "Laptop", &hash_token(&host_token))
            .await
            .expect("the Host Session");
        let derived_token = fixture
            .control
            .store()
            .issue_space_session(space.id, owner.id, host_session.id)
            .await
            .expect("the derived Space credential");

        let derived = fixture
            .control
            .sessions()
            .resolve_space_credential(space.id, &hash_token(&derived_token))
            .await
            .expect("the derived credential resolves")
            .expect("the derived credential is live");
        assert_eq!(derived.kind, SpaceCredentialKind::SpaceSession);
        assert_eq!(derived.resolved.account.id, owner.id);
        assert_eq!(derived.resolved.session.id, host_session.id);
        assert_eq!(derived.resolved.role, "owner");

        let root = fixture
            .control
            .sessions()
            .resolve_space_credential(space.id, &hash_token(&host_token))
            .await
            .expect("the root Session resolves")
            .expect("the root Session is live");
        assert_eq!(root.kind, SpaceCredentialKind::HostSession);
        assert_eq!(root.resolved.session.id, host_session.id);
    }

    #[tokio::test]
    async fn a_single_origin_space_accepts_only_the_root_session() {
        let fixture = ControlPlaneFixture::hosted().await;
        let owner = fixture
            .create_account("owner@example.com", "Owner", false)
            .await;
        let space = space_with_owner(&fixture, &owner, "space-one").await;
        let host_token = random_token();
        let host_session = fixture
            .control
            .store()
            .create_session(owner.id, "browser", "Laptop", &hash_token(&host_token))
            .await
            .expect("the Host Session");
        let derived_token = fixture
            .control
            .store()
            .issue_space_session(space.id, owner.id, host_session.id)
            .await
            .expect("a derived credential row");

        assert!(
            fixture
                .control
                .sessions()
                .resolve_space_credential(space.id, &hash_token(&derived_token))
                .await
                .expect("the derived lookup succeeds")
                .is_none(),
            "a single-Origin Space has no derived credential path"
        );
        let root = fixture
            .control
            .sessions()
            .resolve_space_credential(space.id, &hash_token(&host_token))
            .await
            .expect("the root Session resolves")
            .expect("the root Session is live");
        assert_eq!(root.kind, SpaceCredentialKind::HostSession);
    }

    #[tokio::test]
    async fn a_handoff_exchanges_once_through_the_two_step_facade() {
        let fixture = ControlPlaneFixture::hosted_multi_space().await;
        let owner = fixture
            .create_account("owner@example.com", "Owner", false)
            .await;
        let space = space_with_owner(&fixture, &owner, "space-one").await;
        let host_token = random_token();
        let host_session = fixture
            .control
            .store()
            .create_session(owner.id, "browser", "Laptop", &hash_token(&host_token))
            .await
            .expect("the Host Session");
        let code = random_token();
        let code_hash = hash_token(&code);
        let expires_at = neha::time::Timestamp::now().as_microseconds() + 60_000_000;
        fixture
            .control
            .sessions()
            .create_handoff(&code_hash, space.id, owner.id, host_session.id, expires_at)
            .await
            .expect("the handoff");

        let exchange = fixture
            .control
            .sessions()
            .begin_handoff_exchange(&code_hash, space.id)
            .await
            .expect("the handoff verification")
            .expect("the handoff is live");
        assert_eq!(exchange.space.id, space.id);
        assert_eq!(exchange.account.id, owner.id);
        assert_eq!(exchange.handoff.host_session_id, host_session.id);
        assert!(
            fixture
                .control
                .sessions()
                .begin_handoff_exchange(&code_hash, space.id)
                .await
                .expect("the replay verification")
                .is_none(),
            "a consumed handoff cannot begin a second exchange"
        );

        let sign_in = fixture
            .control
            .sessions()
            .finish_handoff_exchange(&exchange, &code_hash)
            .await
            .expect("the Space credential");
        assert_eq!(sign_in.session.id, host_session.id);
        let resolved = fixture
            .control
            .sessions()
            .resolve_space_credential(space.id, &hash_token(&sign_in.token))
            .await
            .expect("the issued credential resolves")
            .expect("the issued credential is live");
        assert_eq!(resolved.kind, SpaceCredentialKind::SpaceSession);
        assert_eq!(resolved.resolved.account.id, owner.id);
    }

    #[tokio::test]
    async fn a_handoff_is_refused_after_the_membership_left() {
        let fixture = ControlPlaneFixture::hosted_multi_space().await;
        let owner = fixture
            .create_account("owner@example.com", "Owner", false)
            .await;
        let member = fixture
            .create_account("member@example.com", "Member", false)
            .await;
        let space = space_with_owner(&fixture, &owner, "space-one").await;
        fixture
            .control
            .spaces()
            .add_space_member(space.id, member.id)
            .await
            .expect("the Membership");
        let member_token = random_token();
        let member_session = fixture
            .control
            .store()
            .create_session(member.id, "browser", "Phone", &hash_token(&member_token))
            .await
            .expect("the Member Session");
        let code = random_token();
        let code_hash = hash_token(&code);
        let expires_at = neha::time::Timestamp::now().as_microseconds() + 60_000_000;
        fixture
            .control
            .sessions()
            .create_handoff(
                &code_hash,
                space.id,
                member.id,
                member_session.id,
                expires_at,
            )
            .await
            .expect("the handoff");
        fixture
            .control
            .spaces()
            .leave_space(space.id, member.id)
            .await
            .expect("the Member left");

        assert!(
            fixture
                .control
                .sessions()
                .begin_handoff_exchange(&code_hash, space.id)
                .await
                .expect("the handoff verification")
                .is_none(),
            "a handoff must not admit a Member who already left"
        );
    }

    #[tokio::test]
    async fn revoking_by_subject_removes_every_session_and_returns_the_spaces() {
        let fixture = ControlPlaneFixture::hosted_multi_space().await;
        let owner = fixture
            .create_account("owner@example.com", "Owner", false)
            .await;
        let member = fixture
            .create_account("member@example.com", "Member", false)
            .await;
        let space = space_with_owner(&fixture, &owner, "space-one").await;
        fixture
            .control
            .spaces()
            .add_space_member(space.id, member.id)
            .await
            .expect("the Membership");
        let caller_token = random_token();
        let caller = fixture
            .control
            .store()
            .create_session(member.id, "browser", "Laptop", &hash_token(&caller_token))
            .await
            .expect("the caller Session");
        let other_token = random_token();
        let other = fixture
            .control
            .store()
            .create_session(member.id, "cli", "Other", &hash_token(&other_token))
            .await
            .expect("the other Session");
        let derived_token = fixture
            .control
            .store()
            .issue_space_session(space.id, member.id, caller.id)
            .await
            .expect("the derived credential");
        let subject = fixture.control.subject(space.id, member.id);

        assert!(
            fixture
                .control
                .sessions()
                .revoke_all_for_subject(&subject, Id::new())
                .await
                .expect("an unknown caller lookup")
                .is_none(),
            "a caller without a live Session cannot revoke"
        );
        assert_eq!(
            fixture
                .control
                .sessions()
                .sessions_for(member.id)
                .await
                .expect("the Sessions")
                .len(),
            2
        );

        let revocation = fixture
            .control
            .sessions()
            .revoke_all_for_subject(&subject, caller.id)
            .await
            .expect("the revocation")
            .expect("the caller revokes every Session");
        assert_eq!(revocation.space_ids, vec![space.id]);
        let mut removed = revocation.revoked.sessions.clone();
        removed.sort();
        let mut expected = vec![caller.id, other.id];
        expected.sort();
        assert_eq!(removed, expected);
        assert_eq!(revocation.revoked.credentials, vec![(space.id, caller.id)]);
        assert!(
            fixture
                .control
                .sessions()
                .sessions_for(member.id)
                .await
                .expect("the Sessions")
                .is_empty()
        );
        assert!(
            fixture
                .control
                .sessions()
                .resolve_space_credential(space.id, &hash_token(&derived_token))
                .await
                .expect("the derived lookup succeeds")
                .is_none(),
            "the revoke removes the derived Space credential"
        );
        assert!(
            fixture
                .control
                .sessions()
                .revoke_all_for_subject("unknown-subject", caller.id)
                .await
                .expect("an unknown subject lookup")
                .is_none()
        );
    }
}
