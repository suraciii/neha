//! Delegated authentication: handoffs, token resolution, and liveness.

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::role::Role;
use serde::Deserialize;

use crate::identity::{Authenticated, SessionClient};

use super::{ApiError, DELEGATED_ISSUER, DelegatedSignIn, SpaceServer, identity_error};

impl SpaceServer {
    /// Returns whether this Space delegates every sign-in.
    pub(crate) fn delegated(&self) -> bool {
        self.auth_mode.is_delegated()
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
        if let Some(authenticated) = self
            .identity
            .authenticate_session(token)
            .await
            .map_err(identity_error)?
        {
            if let Some((_, auth)) = self.auth_mode.delegated() {
                let active = auth
                    .session_active(authenticated.session.id)
                    .await
                    .map_err(delegated_error)?;
                if !active {
                    let _ = self.identity.forget_session(authenticated.session.id).await;
                    return Ok(None);
                }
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
        let active = auth
            .session_active(identity.host_session_id)
            .await
            .map_err(delegated_error)?;
        if !active {
            return Ok(None);
        }
        let Some(account) = self
            .identity
            .delegated_account(DELEGATED_ISSUER, &identity.subject)
            .await
            .map_err(identity_error)?
        else {
            return Ok(None);
        };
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
        let exists = self
            .identity
            .session_exists(account, session)
            .await
            .map_err(identity_error)?;
        if !exists {
            return Ok(false);
        }
        self.host_session_active(session).await
    }

    /// Returns whether a session still signs its account in, and marks it seen.
    pub(crate) async fn session_is_live(&self, account: Id, session: Id) -> Result<bool, ApiError> {
        let live = self
            .identity
            .session_is_live(account, session)
            .await
            .map_err(identity_error)?;
        if !live {
            return Ok(false);
        }
        self.host_session_active(session).await
    }

    /// Returns whether the hosting layer still admits this session, dropping
    /// the local row when it does not.
    async fn host_session_active(&self, session: Id) -> Result<bool, ApiError> {
        let Some((_, auth)) = self.auth_mode.delegated() else {
            return Ok(true);
        };
        let active = auth
            .session_active(session)
            .await
            .map_err(delegated_error)?;
        if !active {
            let _ = self.identity.forget_session(session).await;
        }

        Ok(active)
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
        let Some(account) = self
            .identity
            .delegated_account(DELEGATED_ISSUER, &sign_in.identity.subject)
            .await
            .map_err(identity_error)?
        else {
            return Err(ApiError::forbidden(
                "this Account is not a member of this Space",
            ));
        };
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
        let _ = self.identity.forget_session(session).await;

        Ok(())
    }

    /// Ends every host session of one delegated subject.
    pub(crate) async fn revoke_host_subject(&self, subject: &str) -> Result<(), ApiError> {
        let Some((_, auth)) = self.auth_mode.delegated() else {
            return Ok(());
        };
        auth.revoke_all(subject).await.map_err(delegated_error)?;

        Ok(())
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
        if let Some(account) = self
            .identity
            .delegated_account(DELEGATED_ISSUER, subject)
            .await
            .map_err(identity_error)?
        {
            return Ok(account);
        }
        let account = self
            .identity
            .create_delegated_account(DELEGATED_ISSUER, subject, display_name, Role::Owner)
            .await
            .map_err(identity_error)?;
        super::sessions::append_join(self, &account).await?;

        Ok(account)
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
    Query(query): Query<HostAuthQuery>,
) -> Response {
    let client = crate::identity::SessionClient::new("browser", "");
    match server.exchange_handoff(&query.code, client).await {
        Ok(sign_in) => {
            let mut response = Redirect::to("/").into_response();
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

/// Maps a hosting-layer refusal to the API's internal failure.
fn delegated_error(message: String) -> ApiError {
    ApiError::internal(format!("delegated authentication failed: {message}"))
}
