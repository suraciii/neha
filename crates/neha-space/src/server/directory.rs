//! Space-scoped access to the Control Plane's member and invitation directory.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use serde::Deserialize;
use std::sync::Arc;

pub use crate::seam::{
    SpaceDirectory, SpaceDirectoryError, SpaceTransferLock, UnavailableSpaceDirectory,
};
use crate::space_backend::DepartureImpact;
pub use neha_space_api::directory::{
    ReceivedInvitationCount, SpaceDirectoryInvitation, SpaceDirectoryInvitationCreated,
    SpaceDirectoryInvitationUrl, SpaceDirectoryMember,
};

use super::{ApiError, Authed, SpaceServer};

/// The optional body accepted when creating a Space invitation.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateInvitation {
    /// The optional recipient note.
    pub label: Option<String>,
    /// Optional use cap (`1` by default, `0` for unlimited).
    pub max_uses: Option<u32>,
    /// The named recipient of a direct invitation: a normalized email or username.
    pub recipient: Option<String>,
    /// The optional caller-supplied idempotency key.
    pub request_id: Option<String>,
    /// The kind of container a link invitation lands its recipient in.
    pub landing_kind: Option<String>,
    /// The container a link invitation lands its recipient in.
    pub landing_id: Option<Id>,
}

fn validate_request_id(value: &str) -> Result<(), ApiError> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
    {
        return Err(ApiError::invalid_argument(
            "a request_id is 1 to 128 safe characters",
        ));
    }
    Ok(())
}

fn directory(server: &SpaceServer) -> Result<&Arc<dyn SpaceDirectory>, ApiError> {
    Ok(&server.directory)
}

fn directory_error(error: SpaceDirectoryError) -> ApiError {
    error.into()
}

fn parse_id(value: &str) -> Result<Id, ApiError> {
    value
        .parse()
        .map_err(|_| ApiError::not_found("no such object in this Space"))
}

/// Lists the current Space's Members for any signed-in Member.
pub(super) async fn members(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
) -> Result<Json<Vec<SpaceDirectoryMember>>, ApiError> {
    Ok(Json(
        directory(&server)?
            .space_members(&server.space_id, session.id)
            .await
            .map_err(directory_error)?,
    ))
}

/// Previews one Member's removal for the Space Owner or an Admin.
pub(super) async fn remove_impact(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
    Path(local_user_id): Path<String>,
) -> Result<Json<DepartureImpact>, ApiError> {
    Ok(Json(
        directory(&server)?
            .remove_impact(&server.space_id, session.id, parse_id(&local_user_id)?)
            .await
            .map_err(directory_error)?,
    ))
}

/// Removes one Member for the Space Owner or an Admin.
pub(super) async fn remove_member(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
    Path(local_user_id): Path<String>,
) -> Result<Response, ApiError> {
    directory(&server)?
        .remove_member(&server.space_id, session.id, parse_id(&local_user_id)?)
        .await
        .map_err(directory_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Previews the caller's own departure.
pub(super) async fn leave_impact(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
) -> Result<Json<DepartureImpact>, ApiError> {
    Ok(Json(
        directory(&server)?
            .leave_impact(&server.space_id, session.id)
            .await
            .map_err(directory_error)?,
    ))
}

/// Ends the caller's Membership and derived credentials.
pub(super) async fn leave_space(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
) -> Result<Response, ApiError> {
    directory(&server)?
        .leave_space(&server.space_id, session.id)
        .await
        .map_err(directory_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Lists this Space's invitations for its Owner or an Admin.
pub(super) async fn invitations(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
) -> Result<Json<Vec<SpaceDirectoryInvitation>>, ApiError> {
    Ok(Json(
        directory(&server)?
            .invitations(&server.space_id, session.id)
            .await
            .map_err(directory_error)?,
    ))
}

/// Creates one invitation; an omitted body makes an unlabeled invitation.
pub(super) async fn create_invitation(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<SpaceDirectoryInvitationCreated>, ApiError> {
    let request = if body.is_empty() {
        CreateInvitation::default()
    } else {
        serde_json::from_slice::<CreateInvitation>(&body)
            .map_err(|_| ApiError::invalid_argument("invalid JSON body"))?
    };
    match (request.landing_kind.as_deref(), request.landing_id) {
        (None, None) => {}
        (Some(kind), Some(id)) => {
            if request.recipient.is_some() {
                return Err(ApiError::invalid_argument(
                    "a direct invitation cannot carry a landing target",
                ));
            }
            let state = server
                .state
                .read()
                .map_err(|_| ApiError::internal("the Space state is locked"))?;
            crate::commands::landing::validate_landing_target(&state, account.id, kind, id)?;
        }
        _ => {
            return Err(ApiError::invalid_argument(
                "landing_kind and landing_id must be provided together",
            ));
        }
    }
    let header_id = headers
        .get("idempotency-key")
        .map(|value| {
            value
                .to_str()
                .map_err(|_| ApiError::invalid_argument("invalid Idempotency-Key"))
        })
        .transpose()?;
    let request_id = match (request.request_id.as_deref(), header_id) {
        (Some(body_id), Some(header_id)) if body_id != header_id => {
            return Err(ApiError::invalid_argument(
                "the request_id and Idempotency-Key differ",
            ));
        }
        (Some(body_id), _) => Some(body_id.to_owned()),
        (None, Some(header_id)) => Some(header_id.to_owned()),
        (None, None) => None,
    };
    if let Some(request_id) = &request_id {
        validate_request_id(request_id)?;
    }
    if request.recipient.is_some() && request.max_uses.is_some_and(|max_uses| max_uses != 1) {
        return Err(ApiError::invalid_argument(
            "a direct invitation admits exactly one Account",
        ));
    }
    Ok(Json(
        directory(&server)?
            .create_invitation(
                &server.space_id,
                session.id,
                request.label.as_deref(),
                request
                    .max_uses
                    .unwrap_or(crate::seam::DEFAULT_SPACE_INVITATION_MAX_USES),
                request.recipient.as_deref(),
                request.landing_kind.as_deref(),
                request.landing_id,
                request_id.as_deref(),
            )
            .await
            .map_err(directory_error)?,
    ))
}

/// Returns one invitation's secret-free metadata for any active Member.
pub(super) async fn invitation_status(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
    Path(invitation_id): Path<String>,
) -> Result<Response, ApiError> {
    let invitation = directory(&server)?
        .invitation_status(&server.space_id, session.id, parse_id(&invitation_id)?)
        .await
        .map_err(directory_error)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(invitation)).into_response())
}

/// Re-derives one pending link invitation's shareable URL.
pub(super) async fn invitation_url(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
    Path(invitation_id): Path<String>,
) -> Result<Response, ApiError> {
    let url = directory(&server)?
        .invitation_url(&server.space_id, session.id, parse_id(&invitation_id)?)
        .await
        .map_err(directory_error)?;
    Ok((
        [(CACHE_CONTROL, "no-store")],
        Json(SpaceDirectoryInvitationUrl { url }),
    )
        .into_response())
}

/// Counts pending direct invitations addressed to the signed-in Account.
pub(super) async fn received_invitation_count(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
) -> Result<Json<ReceivedInvitationCount>, ApiError> {
    let pending_count = directory(&server)?
        .received_invitation_count(&server.space_id, session.id)
        .await
        .map_err(directory_error)?;
    Ok(Json(ReceivedInvitationCount { pending_count }))
}

/// Revokes one pending invitation in this Space.
pub(super) async fn revoke_invitation(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
    Path(invitation_id): Path<String>,
) -> Result<Response, ApiError> {
    directory(&server)?
        .revoke_invitation(&server.space_id, session.id, parse_id(&invitation_id)?)
        .await
        .map_err(directory_error)?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
pub(super) struct RenameSpaceBody {
    pub name: String,
}

#[derive(serde::Serialize)]
pub(super) struct RenameSpaceAnswer {
    pub name: String,
}

/// Renames this Space under Space Owner authority.
pub(super) async fn rename_space(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
    Json(body): Json<RenameSpaceBody>,
) -> Result<Json<RenameSpaceAnswer>, ApiError> {
    let name = directory(&server)?
        .rename_space(&server.space_id, session.id, &body.name)
        .await
        .map_err(directory_error)?;
    Ok(Json(RenameSpaceAnswer { name }))
}
