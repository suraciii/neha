//! Space-scoped access to the Control Plane's member and invitation directory.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use serde::Deserialize;
use serde::Serialize;
use std::sync::Arc;
use ts_rs::TS;

use crate::commands::plane::DepartureImpact;

use super::{ApiError, Authed, BoxFuture, SpaceServer};

/// One Space Member projected through the existing Account-to-local-id mapping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceDirectoryMember {
    /// The User id used by this Space's Record and commands.
    pub local_user_id: Id,
    /// The Control Plane Account id.
    pub account_id: Id,
    /// The Membership's display name.
    pub display_name: String,
    /// The Hosted sign-in email, when this Deployment requires one.
    pub email: Option<String>,
    /// The Local sign-in username, when this Deployment uses one.
    pub username: Option<String>,
    /// `owner`, `admin`, or `member`.
    pub role: String,
    /// When the Membership began, in Unix microseconds.
    pub joined_at: i64,
    /// Whether this Membership is the Space Owner.
    pub is_owner: bool,
    /// Whether the Account is a Deployment Operator.
    pub is_operator: bool,
    /// Whether the Account has a confirmed Authenticator.
    pub has_authenticator: bool,
}

/// The secret-free metadata of one Space invitation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceDirectoryInvitation {
    /// The invitation identifier.
    pub id: Id,
    /// When it was created, in Unix microseconds.
    pub created_at: i64,
    /// When it stops being valid, in Unix microseconds.
    pub expires_at: i64,
    /// `pending`, `used`, `expired`, or `revoked`.
    pub status: String,
    /// The optional note naming its intended recipient.
    pub label: Option<String>,
    /// Maximum distinct Accounts this invitation admits (`0` = unlimited).
    pub max_uses: u32,
    /// How many Accounts have consumed this invitation so far.
    pub use_count: u32,
}

/// The one-time answer that creates a Space invitation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceDirectoryInvitationCreated {
    /// The root-origin invitation link, including its one-time fragment.
    /// Absent on an idempotent replay, which never reveals the secret again.
    pub url: Option<String>,
    /// The invitation's secret-free metadata.
    pub invitation: SpaceDirectoryInvitation,
}

/// A directory refusal translated to the Space API's status and error shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceDirectoryError {
    /// The HTTP status the Space returns.
    pub status: StatusCode,
    /// The stable API error code.
    pub code: &'static str,
    /// The human-readable refusal.
    pub message: String,
}

impl SpaceDirectoryError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    /// The refusal for an object outside this Space or absent from its directory.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// The refusal for a caller whose session or Account is no longer active.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    /// The refusal for a caller who lacks the required authority.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// The refusal for a malformed request.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_argument", message)
    }

    /// The refusal for a committed change whose Space cleanup is pending.
    pub fn cleanup_pending(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "cleanup_pending", message)
    }

    /// A retryable failure after a Record command committed.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message)
    }
}

impl From<SpaceDirectoryError> for ApiError {
    fn from(error: SpaceDirectoryError) -> Self {
        let code = match error.status {
            StatusCode::BAD_REQUEST => neha::error::ErrorCode::InvalidArgument,
            StatusCode::UNAUTHORIZED => neha::error::ErrorCode::Unauthorized,
            StatusCode::FORBIDDEN => neha::error::ErrorCode::Forbidden,
            StatusCode::NOT_FOUND => neha::error::ErrorCode::NotFound,
            StatusCode::CONFLICT => neha::error::ErrorCode::Conflict,
            StatusCode::SERVICE_UNAVAILABLE => neha::error::ErrorCode::Unavailable,
            _ => neha::error::ErrorCode::Internal,
        };
        ApiError::new(error.status, code, error.message).with_wire_code(error.code)
    }
}

/// A held per-Space lock that serializes ownership transfers against concurrent
/// Membership departures across Host replicas.
pub struct SpaceTransferLock(Box<dyn std::any::Any + Send>);

impl SpaceTransferLock {
    /// Creates an opaque transfer lock guard from a backend-specific guard.
    pub(crate) fn new<T: Send + 'static>(guard: T) -> Self {
        Self(Box::new(guard))
    }

    /// Creates a no-op guard for runtimes outside Hosting.
    pub(crate) fn noop() -> Self {
        Self(Box::new(()))
    }

    /// Extracts the backend-specific guard inside Hosting.
    pub(crate) fn into_inner<T: Send + 'static>(self) -> Result<T, Self> {
        match self.0.downcast::<T>() {
            Ok(guard) => Ok(*guard),
            Err(other) => Err(Self(other)),
        }
    }
}

/// The narrow directory seam a delegated Space uses for Settings operations.
///
/// Every method is scoped to one Space. Implementations resolve the caller's
/// Host Account from its live Host Session, translate Space-local User ids
/// through `account_identities`, and refuse ids from any other Space.
pub trait SpaceDirectory: Send + Sync {
    /// Lists this Space's joined Members for any signed-in Member.
    fn space_members<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryMember>, SpaceDirectoryError>>;

    /// Previews one Member's removal for the Space Owner or an Admin.
    fn remove_impact<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>>;

    /// Removes one Member for the Space Owner or an Admin.
    fn remove_member<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Previews the caller's own departure.
    fn leave_impact<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>>;

    /// Ends the caller's Membership and derived credentials.
    fn leave_space<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Resets another Member's Authenticator under Operator authority.
    fn reset_authenticator<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Lists this Space's invitations for its Owner or an Admin.
    fn invitations<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryInvitation>, SpaceDirectoryError>>;

    /// Creates one Space invitation and returns its link once.
    fn create_invitation<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        label: Option<&'a str>,
        max_uses: u32,
        request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitationCreated, SpaceDirectoryError>>;

    /// Revokes one pending invitation in this Space.
    fn revoke_invitation<'a>(
        &'a self,
        space_id: &'a str,
        caller_session: Id,
        invitation_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Reconciles the Control Plane after a role or ownership Event commits.
    fn sync_record_directory<'a>(
        &'a self,
        space_id: &'a str,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>>;

    /// Acquires the per-Space ownership-transfer serialization lock before
    /// verifying target Membership and committing `UserTransferred`.
    fn lock_space_transfer<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<SpaceTransferLock, SpaceDirectoryError>> {
        Box::pin(async { Ok(SpaceTransferLock::noop()) })
    }

    /// Reconciles the Control Plane after `UserTransferred` commits, upgrading
    /// the caller's held transfer lock into the directory lock on the same
    /// database transaction.
    fn sync_record_directory_locked<'a>(
        &'a self,
        space_id: &'a str,
        _lock: SpaceTransferLock,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        self.sync_record_directory(space_id)
    }
}

/// The optional body accepted when creating a Space invitation.
#[derive(Default, Deserialize)]
pub(super) struct CreateInvitation {
    /// The optional recipient note.
    pub label: Option<String>,
    /// Optional use cap (`1` by default, `0` for unlimited).
    pub max_uses: Option<u32>,
    /// The optional caller-supplied idempotency key.
    pub request_id: Option<String>,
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

/// Resets another Member's Authenticator under Operator authority.
pub(super) async fn reset_authenticator(
    State(server): State<Arc<SpaceServer>>,
    Authed { session, .. }: Authed,
    Path(local_user_id): Path<String>,
) -> Result<Response, ApiError> {
    directory(&server)?
        .reset_authenticator(&server.space_id, session.id, parse_id(&local_user_id)?)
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
    Authed { session, .. }: Authed,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<SpaceDirectoryInvitationCreated>, ApiError> {
    let request = if body.is_empty() {
        CreateInvitation::default()
    } else {
        serde_json::from_slice::<CreateInvitation>(&body)
            .map_err(|_| ApiError::invalid_argument("invalid JSON body"))?
    };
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
    Ok(Json(
        directory(&server)?
            .create_invitation(
                &server.space_id,
                session.id,
                request.label.as_deref(),
                request
                    .max_uses
                    .unwrap_or(crate::hosting::DEFAULT_SPACE_INVITATION_MAX_USES),
                request_id.as_deref(),
            )
            .await
            .map_err(directory_error)?,
    ))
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

/// The directory refusal used by a directly opened runtime outside Hosting.
///
/// Unified `neha serve` always supplies the Hosting directory. Role sync stays
/// a no-op here so lower-level startup and command tests need no second
/// Control Plane implementation; every Settings route remains unavailable.
pub struct UnavailableSpaceDirectory;

impl SpaceDirectory for UnavailableSpaceDirectory {
    fn space_members<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryMember>, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn remove_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn remove_member<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn leave_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn leave_space<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn reset_authenticator<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn invitations<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryInvitation>, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn create_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _label: Option<&'a str>,
        _max_uses: u32,
        _request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitationCreated, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn revoke_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _invitation_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("no Settings directory")) })
    }

    fn sync_record_directory<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }
}
