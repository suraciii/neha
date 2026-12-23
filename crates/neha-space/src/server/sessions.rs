//! Record join repair, Session revocation, and Space sign-out.

use std::sync::Arc;

use axum::extract::{Json, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::broadcast;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};

use crate::identity::Account;
use neha_record_sql::store::AppendRequest;

use super::{ApiError, Authed, SpaceServer, browser_request, identity_error, resolve_headers};

/// Whether one revocation broadcast ends a socket's Session.
pub(super) async fn revocation_ends(
    server: &Arc<SpaceServer>,
    account: Id,
    session: &crate::identity::Session,
    revoked: Result<Id, broadcast::error::RecvError>,
) -> bool {
    match revoked {
        Ok(ended) => ended == session.id,
        Err(broadcast::error::RecvError::Lagged(_)) => !server
            .session_is_live_with_source(account, session)
            .await
            .unwrap_or(false),
        Err(broadcast::error::RecvError::Closed) => false,
    }
}

/// Whether one revocation broadcast ends a read-only viewer's Session without
/// extending its `last_seen` timestamp.
pub(super) async fn revocation_ends_read_only(
    server: &Arc<SpaceServer>,
    account: Id,
    session: &crate::identity::Session,
    revoked: Result<Id, broadcast::error::RecvError>,
) -> bool {
    match revoked {
        Ok(ended) => ended == session.id,
        Err(broadcast::error::RecvError::Lagged(_)) => !server
            .session_exists_with_source(account, session)
            .await
            .unwrap_or(false),
        Err(broadcast::error::RecvError::Closed) => false,
    }
}

/// Adds the Record entry for a Membership the Control Plane already admitted.
pub(super) async fn append_join(server: &SpaceServer, account: &Account) -> Result<(), ApiError> {
    let joined = EventDraft::new(
        EventKind::UserJoined,
        Author::User(account.id),
        serde_json::json!({
            "display_name": account.display_name,
            "is_admin": account.is_admin,
        }),
    );
    server
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("join:{}", account.id),
            vec![joined],
        ))
        .await
        .map_err(crate::commands::store_error)?;
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct LogoutRequest {
    /// End every Session of the Account, not only this one.
    #[serde(default)]
    all: bool,
}

/// Signs the caller out of this Space only.
pub(super) async fn logout_space(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Authed { session, .. }: Authed,
    Json(request): Json<LogoutRequest>,
) -> Result<Response, ApiError> {
    if request.all {
        return Err(ApiError::invalid_argument(
            "a Space-only sign-out cannot end every Session",
        ));
    }
    server.revoke_space_session(session.id).await?;
    let _ = server.revocations.send(session.id);
    let mut response = Json(serde_json::json!({"signed_out": true})).into_response();
    if browser_request(&server, &headers)
        && let Some(origin) = resolve_headers(&server, &headers)
    {
        for (name, value) in server.clear_session_headers(&origin) {
            if let Some(name) = name {
                response.headers_mut().append(name, value);
            }
        }
    }
    Ok(response)
}

/// Signs the caller out of one Space, or every client of the Account out.
pub(super) async fn logout(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Authed { account, session }: Authed,
    Json(request): Json<LogoutRequest>,
) -> Result<Response, ApiError> {
    if request.all {
        let subject = server
            .identity
            .delegated_subject(account.id)
            .await
            .map_err(identity_error)?
            .ok_or_else(|| ApiError::internal("this Account has no Control Plane subject"))?;
        server.revoke_host_subject(&subject, session.id).await?;
    } else {
        server.revoke_host_session(session.id).await?;
    }
    let _ = server.revocations.send(session.id);

    let mut response = Json(serde_json::json!({"signed_out": true})).into_response();
    if browser_request(&server, &headers)
        && let Some(origin) = resolve_headers(&server, &headers)
    {
        for (name, value) in server.clear_session_headers(&origin) {
            if let Some(name) = name {
                response.headers_mut().append(name, value);
            }
        }
    }
    Ok(response)
}
