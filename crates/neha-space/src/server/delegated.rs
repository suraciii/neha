//! Delegated authentication: handoffs, token resolution, and liveness.

use std::collections::HashSet;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::role::Role;
use serde::Deserialize;

use crate::identity::{Authenticated, Session, SessionClient};

use super::{ApiError, DELEGATED_ISSUER, DelegatedSignIn, SpaceServer, identity_error};

impl SpaceServer {
    /// Returns whether this Space delegates every sign-in.
    pub(crate) fn delegated(&self) -> bool {
        self.auth_mode.is_delegated()
    }

    /// Returns whether this Space shares its Control Plane's origin and cookie.
    pub(crate) fn single_origin(&self) -> bool {
        self.delegated()
            && matches!(
                self.plane.config.policy.address_mode,
                crate::config::AddressMode::SingleOrigin { .. }
            )
    }

    /// Returns the account and session a token signs in, resolving a delegated
    /// token the first time this Space sees it.
    ///
    /// A local Space keeps its existing behaviour. A delegated Space first
    /// asks its own sessions, then the hosting layer; every answer is checked
    /// against the host session's liveness, so a revoked device stops acting
    /// at the next request even when its local row remains.
    pub(crate) async fn authenticate_token(
        &self,
        token: &str,
    ) -> Result<Option<Authenticated>, ApiError> {
        if self.single_origin() {
            let (space_id, auth) = self
                .auth_mode
                .delegated()
                .ok_or_else(|| ApiError::internal("this Space has no delegated authority"))?;
            let Some(identity) = auth
                .resolve_token(space_id, token)
                .await
                .map_err(delegated_error)?
            else {
                return Ok(None);
            };
            let Some(account) = self
                .identity
                .delegated_account(DELEGATED_ISSUER, &identity.subject)
                .await
                .map_err(identity_error)?
            else {
                return Ok(None);
            };
            return Ok(Some(Authenticated {
                account,
                session: Session {
                    id: identity.host_session_id,
                    kind: identity.kind,
                    name: identity.name,
                    created_at: identity.created_at,
                    last_seen: identity.last_seen,
                },
            }));
        }
        if let Some(authenticated) = self
            .identity
            .authenticate_session(token)
            .await
            .map_err(identity_error)?
        {
            if let Some((space_id, auth)) = self.auth_mode.delegated() {
                // The local row can outlive a host-side revoke. Check the exact
                // token digest, not just any live credential for this host
                // session, so a later re-entry cannot revive the old token.
                let Some(identity) = auth
                    .resolve_token(space_id, token)
                    .await
                    .map_err(delegated_error)?
                else {
                    return Ok(None);
                };
                if identity.host_session_id != authenticated.session.id
                    || !self
                        .host_session_active(authenticated.account.id, authenticated.session.id)
                        .await?
                {
                    return Ok(None);
                }
                let _ = auth.touch_session(authenticated.session.id).await;
            }
            return Ok(Some(authenticated));
        }

        let Some((space_id, auth)) = self.auth_mode.delegated() else {
            return Ok(None);
        };
        let Some(identity) = auth
            .resolve_token(space_id, token)
            .await
            .map_err(delegated_error)?
        else {
            return Ok(None);
        };
        let Some(account) = self
            .identity
            .delegated_account(DELEGATED_ISSUER, &identity.subject)
            .await
            .map_err(identity_error)?
        else {
            return Ok(None);
        };
        let active = auth
            .space_session_active(space_id, &identity.subject, identity.host_session_id)
            .await
            .map_err(delegated_error)?;
        if !active {
            return Ok(None);
        }
        let _ = auth.touch_session(identity.host_session_id).await;
        self.identity
            .ensure_delegated_session(
                account.id,
                identity.host_session_id,
                token,
                SessionClient::default(),
            )
            .await
            .map_err(identity_error)?;

        self.identity
            .authenticate_session(token)
            .await
            .map_err(identity_error)
    }

    /// Returns whether a session still signs its account in, without marking
    /// it seen, and checks the host session in a delegated Space.
    pub(crate) async fn session_exists(&self, account: Id, session: Id) -> Result<bool, ApiError> {
        if self.single_origin() {
            return self.host_session_active(account, session).await;
        }
        let exists = self
            .identity
            .session_exists(account, session)
            .await
            .map_err(identity_error)?;
        if !exists {
            return Ok(false);
        }
        self.host_session_active(account, session).await
    }

    /// Extends the host session when a Space connection uses it.
    async fn touch_host_session(&self, session: Id) {
        if let Some((_, auth)) = self.auth_mode.delegated() {
            let _ = auth.touch_session(session).await;
        }
    }

    /// Returns whether a session still signs its account in, and marks it seen.
    pub(crate) async fn session_is_live(&self, account: Id, session: Id) -> Result<bool, ApiError> {
        if self.single_origin() {
            let active = self.host_session_active(account, session).await?;
            if active {
                self.touch_host_session(session).await;
            }
            return Ok(active);
        }
        let live = self
            .identity
            .session_is_live(account, session)
            .await
            .map_err(identity_error)?;
        if !live {
            return Ok(false);
        }
        let active = self.host_session_active(account, session).await?;
        if active {
            self.touch_host_session(session).await;
        }
        Ok(active)
    }

    /// Returns whether the hosting layer still admits this session, dropping
    /// the local row when it does not.
    async fn host_session_active(&self, account: Id, session: Id) -> Result<bool, ApiError> {
        let Some((space_id, auth)) = self.auth_mode.delegated() else {
            return Ok(true);
        };
        let subject = self
            .identity
            .delegated_subject(account)
            .await
            .map_err(identity_error)?;
        let Some(subject) = subject else {
            return Ok(false);
        };
        let active = auth
            .space_session_active(space_id, &subject, session)
            .await
            .map_err(delegated_error)?;
        if !active && !self.single_origin() {
            let _ = self.identity.forget_session(session).await;
        }

        Ok(active)
    }

    /// Returns the live Session identifiers this Space admits for one Account.
    pub(crate) async fn live_session_ids(&self, account: Id) -> Result<HashSet<Id>, ApiError> {
        if self.single_origin() {
            let (space_id, auth) = self
                .auth_mode
                .delegated()
                .ok_or_else(|| ApiError::internal("this Space has no delegated authority"))?;
            let subject = self
                .identity
                .delegated_subject(account)
                .await
                .map_err(identity_error)?
                .ok_or_else(|| {
                    ApiError::new(
                        StatusCode::UNAUTHORIZED,
                        ErrorCode::Unauthorized,
                        "this Account has no Membership",
                    )
                })?;
            let sessions = auth
                .live_sessions(space_id, &subject)
                .await
                .map_err(delegated_error)?;
            return Ok(sessions.into_iter().collect());
        }
        self.identity
            .live_session_ids()
            .await
            .map_err(identity_error)
    }

    /// Returns every live Session identifier this Space admits.
    pub(crate) async fn all_live_session_ids(&self) -> Result<HashSet<Id>, ApiError> {
        if self.single_origin() {
            let (space_id, auth) = self
                .auth_mode
                .delegated()
                .ok_or_else(|| ApiError::internal("this Space has no delegated authority"))?;
            let sessions = auth
                .all_live_sessions(space_id)
                .await
                .map_err(delegated_error)?;
            return Ok(sessions.into_iter().collect());
        }
        self.identity
            .live_session_ids()
            .await
            .map_err(identity_error)
    }

    /// Consumes a handoff code and stores the local session it admits.
    ///
    /// The Account's local Membership must already exist: the hosting layer
    /// decides who belongs to this Space, and this Space only resolves the
    /// identity it was given.
    pub(crate) async fn exchange_handoff(
        &self,
        code: &str,
        client: SessionClient,
    ) -> Result<DelegatedSignIn, ApiError> {
        let Some((space_id, auth)) = self.auth_mode.delegated() else {
            return Err(ApiError::not_found("this Space does not accept a handoff"));
        };
        let Some(sign_in) = auth
            .exchange_handoff(space_id, code)
            .await
            .map_err(delegated_error)?
        else {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "the handoff is not usable",
            ));
        };
        let account = match self
            .identity
            .delegated_account(DELEGATED_ISSUER, &sign_in.identity.subject)
            .await
            .map_err(identity_error)?
        {
            Some(account) => account,
            None => {
                self.provision_delegated_member(
                    &sign_in.identity.subject,
                    &sign_in.identity.display_name,
                )
                .await?
            }
        };
        let active = auth
            .space_session_active(
                space_id,
                &sign_in.identity.subject,
                sign_in.identity.host_session_id,
            )
            .await
            .map_err(delegated_error)?;
        if !active {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "the handoff is not usable",
            ));
        }
        self.identity
            .ensure_delegated_session(
                account.id,
                sign_in.identity.host_session_id,
                &sign_in.token,
                client,
            )
            .await
            .map_err(identity_error)?;

        Ok(sign_in)
    }

    /// Ends the host session behind one of this Space's sessions.
    pub(crate) async fn revoke_host_session(&self, session: Id) -> Result<(), ApiError> {
        let Some((_, auth)) = self.auth_mode.delegated() else {
            return Ok(());
        };
        auth.revoke_session(session)
            .await
            .map_err(delegated_error)?;
        if !self.single_origin() {
            let _ = self.identity.forget_session(session).await;
        }

        Ok(())
    }

    /// Ends one host session's credentials in this Space without signing the
    /// Account out of the deployment or any other Space.
    pub(crate) async fn revoke_space_session(&self, session: Id) -> Result<(), ApiError> {
        let Some((space_id, auth)) = self.auth_mode.delegated() else {
            return Ok(());
        };
        auth.revoke_space_session(space_id, session)
            .await
            .map_err(delegated_error)?;

        Ok(())
    }

    /// Ends every host session of one delegated subject.
    pub(crate) async fn revoke_host_subject(
        &self,
        subject: &str,
        caller: Id,
    ) -> Result<(), ApiError> {
        let Some((_, auth)) = self.auth_mode.delegated() else {
            return Ok(());
        };
        match auth.revoke_all(subject, caller).await {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "this session was removed".to_owned(),
            )),
            Err(message) => Err(delegated_error(message)),
        }
    }

    /// Drops a session the hosting layer ended and tells every long-lived
    /// reader in this Space to stop.
    pub(crate) async fn end_delegated_session(&self, session: Id) {
        if !self.single_origin() {
            let _ = self.identity.forget_session(session).await;
        }
        let _ = self.revocations.send(session);
    }

    /// Ends every local session and push device of one delegated Account.
    /// Returns whether push cleanup is still pending after sockets were
    /// revoked and the rest of the leave can proceed.
    pub(crate) async fn end_delegated_sessions(&self, account: Id) -> Result<bool, ApiError> {
        let sessions = if self.single_origin() {
            self.fanout.sessions_for_account(account)
        } else {
            self.identity
                .end_sessions_for_account(account)
                .await
                .map_err(identity_error)?
        };
        // Revoke live sockets before any best-effort push cleanup. A corrupt
        // or unwritable push store must not keep the Member's Runs and
        // Computers authorized.
        for session in sessions {
            let _ = self.revocations.send(session);
        }
        let push_pending = if let Err(error) = self.push.remove_account(account).await {
            tracing::warn!(
                target: "neha::push",
                event = "push.member_cleanup_failed",
                account = %account,
                error = ?error,
                "a departed Member's push devices could not be removed"
            );
            true
        } else {
            false
        };
        Ok(push_pending)
    }

    /// Disposes of the local resources one delegated Member left behind.
    pub(crate) async fn remove_delegated_member(
        &self,
        subject: &str,
        generation: i64,
    ) -> Result<(), ApiError> {
        crate::commands::member_leave::remove(self, subject, generation).await
    }

    /// Creates the owner Membership a newly hosted Space starts with.
    ///
    /// A retried call answers the Membership the subject already owns, so a
    /// create repaired after a crash makes no second owner.
    pub(crate) async fn provision_delegated_owner(
        &self,
        subject: &str,
        display_name: &str,
    ) -> Result<crate::identity::Account, ApiError> {
        self.provision_delegated(subject, display_name, Role::Owner)
            .await
    }

    /// Creates the Member Membership an invited delegated Account first joins.
    ///
    /// A retried call answers the Membership already bound to the subject, so
    /// finishing a handoff after a transient failure makes no second Member.
    pub(crate) async fn provision_delegated_member(
        &self,
        subject: &str,
        display_name: &str,
    ) -> Result<crate::identity::Account, ApiError> {
        self.provision_delegated(subject, display_name, Role::Member)
            .await
    }

    /// Creates one delegated Membership and repairs a join interrupted before
    /// its event reached the record. The lock covers both steps so a concurrent
    /// retry cannot observe an account whose join is still missing.
    async fn provision_delegated(
        &self,
        subject: &str,
        display_name: &str,
        role: Role,
    ) -> Result<crate::identity::Account, ApiError> {
        let _provisioning = self.provisioning.lock().await;
        if let Some(mut account) = self
            .identity
            .delegated_account(DELEGATED_ISSUER, subject)
            .await
            .map_err(identity_error)?
        {
            let joined = self
                .state
                .read()
                .map_err(|_| ApiError::internal("the Space state is locked"))?
                .users
                .contains_key(&account.id);
            if !joined {
                // A Member who left keeps the local identity row. Re-entering
                // with a fresh invitation must use that invitation's role,
                // never the Admin/Owner role from before the leave.
                self.identity
                    .set_role(account.id, role)
                    .await
                    .map_err(identity_error)?;
                account.role = role;
                account.is_admin = role.administers();
            }
            self.ensure_delegated_join(&account).await?;
            return Ok(account);
        }
        let account = self
            .identity
            .create_delegated_account(DELEGATED_ISSUER, subject, display_name, role)
            .await
            .map_err(identity_error)?;
        self.ensure_delegated_join(&account).await?;

        Ok(account)
    }

    /// Adds the roster entry for an account only when it is still missing.
    async fn ensure_delegated_join(
        &self,
        account: &crate::identity::Account,
    ) -> Result<(), ApiError> {
        let joined = self
            .state
            .read()
            .map_err(|_| ApiError::internal("the Space state is locked"))?
            .users
            .contains_key(&account.id);
        if joined {
            return Ok(());
        }
        super::sessions::append_join(self, account).await
    }
}

#[derive(Deserialize)]
pub(super) struct HostAuthQuery {
    /// The one-time code the hosting layer made for this Space.
    code: String,
}

/// Exchanges a hosting handoff for this Space's session cookie.
///
/// The code is consumed before the answer, so a replay opens nothing. A
/// browser then continues at the Space's root with its own host-only cookie.
pub(super) async fn host_auth(
    State(server): State<std::sync::Arc<SpaceServer>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<HostAuthQuery>,
) -> Response {
    let Some((space_id, auth)) = server.auth_mode.delegated() else {
        return Redirect::to("/?auth=failed").into_response();
    };
    let Ok(Some(root)) = auth.root_origin(space_id).await else {
        return Redirect::to("/?auth=failed").into_response();
    };
    if !handoff_from_root(&headers, &root) {
        return Redirect::to("/?auth=failed").into_response();
    }
    let client = crate::identity::SessionClient::new("browser", "");
    match server.exchange_handoff(&query.code, client).await {
        Ok(sign_in) => {
            let mut response = Redirect::to("/?auth=ok").into_response();
            for (name, value) in server.session_headers(&sign_in.token) {
                if let Some(name) = name {
                    response.headers_mut().append(name, value);
                }
            }
            response
        }
        Err(_) => Redirect::to("/?auth=failed").into_response(),
    }
}

/// Serves a Space page, or sends a browser without a Space session back to
/// the deployment root so it can sign in there.
pub(super) async fn space_page(
    State(server): State<std::sync::Arc<SpaceServer>>,
    headers: axum::http::HeaderMap,
    uri: axum::http::Uri,
) -> Response {
    if super::client::page_asset(uri.path())
        || super::client::browser_session(&server, &headers)
            .await
            .is_some()
    {
        return super::client::client_file(State(server), headers, uri).await;
    }
    if server.single_origin() {
        return super::client::client_file(State(server), headers, uri).await;
    }
    let Some((space_id, auth)) = server.auth_mode.delegated() else {
        return Redirect::to("/").into_response();
    };
    let Ok(Some(root)) = auth.root_origin(space_id).await else {
        return Redirect::to("/").into_response();
    };
    let Ok(mut root) = reqwest::Url::parse(&root) else {
        return Redirect::to("/").into_response();
    };
    root.set_path("/login");
    root.set_query(None);
    root.set_fragment(None);
    root.query_pairs_mut().append_pair("space", space_id);
    // A failed handoff must not bounce between the Space and the root forever.
    if uri.query().is_some_and(|query| {
        query
            .split('&')
            .any(|part| part == "auth=failed" || part == "auth=ok")
    }) {
        root.query_pairs_mut().append_pair("failed", "1");
    }
    (
        StatusCode::FOUND,
        [(axum::http::header::LOCATION, root.as_str())],
    )
        .into_response()
}

/// A handoff is a navigation from the deployment's root page, never a link
/// pasted from somewhere else.
fn handoff_from_root(headers: &axum::http::HeaderMap, root: &str) -> bool {
    let Some(referer) = headers
        .get(axum::http::header::REFERER)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Ok(referer) = reqwest::Url::parse(referer) else {
        return false;
    };
    referer.origin().ascii_serialization() == root.trim_end_matches('/')
}

/// Maps a hosting-layer refusal to the API's internal failure.
fn delegated_error(message: String) -> ApiError {
    ApiError::internal(format!("delegated authentication failed: {message}"))
}
