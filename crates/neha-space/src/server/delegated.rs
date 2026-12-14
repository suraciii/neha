//! Control Plane handoffs, token resolution, and Session liveness.

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::role::Role;
use serde::Deserialize;

use crate::identity::{Authenticated, DelegatedCredentialSource, Session, SessionClient};

use super::{
    ApiError, DELEGATED_ISSUER, DelegatedSignIn, SpaceServer, identity_error, resolve_headers,
};

impl SpaceServer {
    /// Returns whether this Space shares its Control Plane's origin and cookie.
    pub(crate) fn single_origin(&self) -> bool {
        matches!(
            self.plane.config.policy.address_mode,
            crate::config::AddressMode::SingleOrigin { .. }
        )
    }

    /// Returns the account and session a token signs in.
    ///
    /// The Space synthesizes the Session from Control Plane facts and never
    /// reads or writes a Space-local Session row.
    pub(crate) async fn authenticate_token(
        &self,
        token: &str,
    ) -> Result<Option<Authenticated>, ApiError> {
        let Some(identity) = self
            .authority
            .resolve_token(&self.space_id, token)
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
        if !self
            .authority
            .space_session_active(
                &self.space_id,
                &identity.subject,
                identity.host_session_id,
                identity.credential_source,
            )
            .await
            .map_err(delegated_error)?
        {
            return Ok(None);
        }
        let _ = self.authority.touch_session(identity.host_session_id).await;
        Ok(Some(Authenticated {
            account,
            session: Session {
                id: identity.host_session_id,
                kind: identity.kind,
                name: identity.name,
                created_at: identity.created_at,
                last_seen: identity.last_seen,
                credential_source: Some(identity.credential_source),
            },
        }))
    }

    /// Returns whether a session still signs its account in, without marking
    /// it seen. Callers that have the original credential use the source-aware
    /// method below; this compatibility path treats the id as a Host Session.
    #[doc(hidden)]
    pub async fn session_exists(&self, account: Id, session: Id) -> Result<bool, ApiError> {
        self.host_session_active(account, session, DelegatedCredentialSource::HostSession)
            .await
    }

    /// Returns whether the exact credential that admitted a Session is live.
    pub(crate) async fn session_exists_with_source(
        &self,
        account: Id,
        session: &Session,
    ) -> Result<bool, ApiError> {
        self.host_session_active_source(account, session).await
    }

    /// Extends the host session when a Space connection uses it.
    async fn touch_host_session(&self, session: Id) {
        let _ = self.authority.touch_session(session).await;
    }

    /// Returns whether the exact credential that admitted a Session is live,
    /// and marks its Host Session seen.
    #[doc(hidden)]
    pub async fn session_is_live_with_source(
        &self,
        account: Id,
        session: &Session,
    ) -> Result<bool, ApiError> {
        let active = self.host_session_active_source(account, session).await?;
        if active {
            self.touch_host_session(session.id).await;
        }
        Ok(active)
    }

    /// Returns whether the Control Plane still admits the exact credential.
    async fn host_session_active_source(
        &self,
        account: Id,
        session: &Session,
    ) -> Result<bool, ApiError> {
        let subject = self
            .identity
            .delegated_subject(account)
            .await
            .map_err(identity_error)?;
        let Some(subject) = subject else {
            return Ok(false);
        };
        let source = session
            .credential_source
            .unwrap_or(DelegatedCredentialSource::HostSession);
        self.authority
            .space_session_active(&self.space_id, &subject, session.id, source)
            .await
            .map_err(delegated_error)
    }

    /// Returns whether a Session id is live when the caller has no credential
    /// source. Native Host Sessions remain authoritative on this compatibility
    /// path; socket and viewer liveness use the source-aware methods above.
    async fn host_session_active(
        &self,
        account: Id,
        session: Id,
        source: DelegatedCredentialSource,
    ) -> Result<bool, ApiError> {
        let subject = self
            .identity
            .delegated_subject(account)
            .await
            .map_err(identity_error)?;
        let Some(subject) = subject else {
            return Ok(false);
        };
        self.authority
            .space_session_active(&self.space_id, &subject, session, source)
            .await
            .map_err(delegated_error)
    }

    /// Returns the live Session identifiers this Space admits for one Account.
    #[doc(hidden)]
    pub async fn live_session_ids(&self, account: Id) -> Result<HashSet<Id>, ApiError> {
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
        let sessions = self
            .authority
            .live_sessions(&self.space_id, &subject)
            .await
            .map_err(delegated_error)?;
        Ok(sessions.into_iter().collect())
    }

    /// Returns every live Session identifier this Space admits.
    #[doc(hidden)]
    pub async fn all_live_session_ids(&self) -> Result<HashSet<Id>, ApiError> {
        let sessions = self
            .authority
            .all_live_sessions(&self.space_id)
            .await
            .map_err(delegated_error)?;
        Ok(sessions.into_iter().collect())
    }

    /// Consumes a handoff code and returns its Host-side Session facts.
    ///
    /// The Account's local Membership must already exist: the hosting layer
    /// decides who belongs to this Space, and this Space only resolves the
    /// identity it was given.
    pub(crate) async fn exchange_handoff(
        &self,
        code: &str,
        _client: SessionClient,
    ) -> Result<DelegatedSignIn, ApiError> {
        let Some(sign_in) = self
            .authority
            .exchange_handoff(&self.space_id, code)
            .await
            .map_err(delegated_error)?
        else {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "the handoff is not usable",
            ));
        };
        if self
            .identity
            .delegated_account(DELEGATED_ISSUER, &sign_in.identity.subject)
            .await
            .map_err(identity_error)?
            .is_none()
        {
            self.provision_delegated_member(
                &sign_in.identity.subject,
                &sign_in.identity.display_name,
            )
            .await?;
        }
        let active = self
            .authority
            .space_session_active(
                &self.space_id,
                &sign_in.identity.subject,
                sign_in.identity.host_session_id,
                DelegatedCredentialSource::HostSession,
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
        Ok(sign_in)
    }

    /// Ends the host session behind one of this Space's sessions.
    pub(crate) async fn revoke_host_session(&self, session: Id) -> Result<(), ApiError> {
        self.authority
            .revoke_session(session)
            .await
            .map_err(delegated_error)?;
        Ok(())
    }

    /// Ends one host session's credentials in this Space without signing the
    /// Account out of the deployment or any other Space.
    pub(crate) async fn revoke_space_session(&self, session: Id) -> Result<(), ApiError> {
        self.authority
            .revoke_space_session(&self.space_id, session)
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
        match self.authority.revoke_all(subject, caller).await {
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
    #[doc(hidden)]
    pub async fn end_delegated_session(&self, session: Id) {
        let _ = self.revocations.send(session);
    }

    /// Ends every local session and push device of one delegated Account.
    /// Returns whether push cleanup is still pending after sockets were
    /// revoked and the rest of the leave can proceed.
    #[doc(hidden)]
    pub async fn end_delegated_sessions(self: &Arc<Self>, account: Id) -> Result<bool, ApiError> {
        // Revoke command sockets before any cleanup that can wait on a screen
        // guard or a Record append. A stalled release must not leave a departed
        // Member's command socket usable while cleanup is pending.
        let sessions = self.fanout.sessions_for_account(account);
        for session in sessions {
            let _ = self.revocations.send(session);
        }
        // Screen readers do not register in the command fanout. Cancel their
        // relays directly so departure never waits for the 30-second liveness
        // poll, then settle held or reconnect-grace control through the
        // recorded release path. A failed release remains retryable.
        self.screens
            .close_account(self, account)
            .await
            .map_err(|error| {
                ApiError::internal(format!("screen control cleanup failed: {error}"))
            })?;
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
    #[doc(hidden)]
    pub async fn remove_delegated_member(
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
    #[doc(hidden)]
    pub async fn provision_delegated_owner(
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
    #[doc(hidden)]
    pub async fn provision_delegated_member(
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
    /// Where the deployment asked this Space to land the browser. Only the
    /// fixed `settings` value is understood; anything else, including an
    /// absent value from a URL a Space Pod predates, lands at the root.
    #[serde(default)]
    to: Option<String>,
}

/// The one handoff destination this Space understands.
const SETTINGS_DESTINATION: &str = "settings";
/// Where a settings handoff lands once the Space signs the browser in.
const SETTINGS_AUTH_OK: &str = "/settings/general?auth=ok";

/// Exchanges a hosting handoff for this Space's session cookie.
///
/// The code is consumed before the answer, so a replay opens nothing. A
/// browser then continues at the Space's root, or at the one Settings page a
/// signed handoff may name, with its own host-only cookie.
pub(super) async fn host_auth(
    State(server): State<std::sync::Arc<SpaceServer>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<HostAuthQuery>,
) -> Response {
    let Ok(Some(root)) = server.authority.root_origin(&server.space_id).await else {
        return Redirect::to("/?auth=failed").into_response();
    };
    if !handoff_from_root(&headers, &root) {
        return Redirect::to("/?auth=failed").into_response();
    }
    let client = crate::identity::SessionClient::new("browser", "");
    match server.exchange_handoff(&query.code, client).await {
        Ok(sign_in) => {
            let destination = if query.to.as_deref() == Some(SETTINGS_DESTINATION) {
                SETTINGS_AUTH_OK
            } else {
                "/?auth=ok"
            };
            let mut response = Redirect::to(destination).into_response();
            if let Some(origin) = resolve_headers(&server, &headers) {
                for (name, value) in server.session_headers(&origin, &sign_in.token) {
                    if let Some(name) = name {
                        response.headers_mut().append(name, value);
                    }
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
    let Ok(Some(root)) = server.authority.root_origin(&server.space_id).await else {
        return Redirect::to("/").into_response();
    };
    let Ok(mut root) = reqwest::Url::parse(&root) else {
        return Redirect::to("/").into_response();
    };
    root.set_path("/login");
    root.set_query(None);
    root.set_fragment(None);
    root.query_pairs_mut()
        .append_pair("space", &server.space_id);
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

impl crate::push::PushHost for SpaceServer {
    fn live_session_ids(&self, account: Id) -> futures_util::future::BoxFuture<'_, HashSet<Id>> {
        Box::pin(async move {
            SpaceServer::live_session_ids(self, account)
                .await
                .unwrap_or_default()
        })
    }

    fn session_exists(
        &self,
        account: Id,
        session: Id,
    ) -> futures_util::future::BoxFuture<'_, bool> {
        Box::pin(async move {
            SpaceServer::session_exists(self, account, session)
                .await
                .unwrap_or(false)
        })
    }

    fn suppresses(&self, account: Id, kind: crate::presence::NoticeKind, conversation: Id) -> bool {
        self.presence.suppresses(account, kind, conversation)
    }
}
