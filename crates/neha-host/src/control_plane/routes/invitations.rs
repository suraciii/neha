//! Account invitations, Space invitations, and Desktop handoff.

use std::sync::Arc;

use axum::extract::{ConnectInfo, OriginalUri, Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use neha::id::Id;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    AcceptInvitationResponse, AcceptReceivedSpaceInvitationRequest, CreatedInvitation,
    HostApiError, HostAuthed, InvitationsResponse, ReceivedSpaceInvitationAccepted,
    ReceivedSpaceInvitationsResponse, SpaceInvitationComplete, UrlResponse, account_json,
    mail_locale, require_origin, set_cookie,
};

use crate::control_plane::{ControlPlane, SpaceInvitationRegistration};

use super::auth::require_password_login;

#[derive(Deserialize)]
pub(super) struct CreateInvitationRequest {
    quota: u32,
}

#[derive(Deserialize)]
pub(super) struct RedeemInvitationRequest {
    token: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    password: String,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct VerifyInvitationRequest {
    token: String,
    email: String,
}

#[derive(Deserialize)]
pub(super) struct AcceptInvitationRequest {
    token: String,
}

#[derive(Deserialize)]
pub(super) struct AcceptSpaceInvitationRequest {
    token: String,
    #[serde(default)]
    display_name: Option<String>,
}

/// The browser's body when it hands an invitation to a Desktop.
#[derive(Deserialize)]
pub(super) struct CreateDesktopHandoffRequest {
    token: String,
}

impl std::fmt::Debug for CreateDesktopHandoffRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateDesktopHandoffRequest")
            // The invitation is a way in and never belongs in a log line.
            .field("token", &"<redacted>")
            .finish()
    }
}

/// The Desktop's body when it redeems a handoff code.
#[derive(Deserialize)]
pub(super) struct RedeemDesktopHandoffRequest {
    code: String,
}

impl std::fmt::Debug for RedeemDesktopHandoffRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedeemDesktopHandoffRequest")
            // The code is a one-time credential and never belongs in a log line.
            .field("code", &"<redacted>")
            .finish()
    }
}

#[derive(Deserialize)]
pub(super) struct VerifySpaceInvitationRequest {
    token: String,
    email: String,
}

#[derive(Deserialize)]
pub(super) struct RegisterSpaceInvitationRequest {
    token: String,
    email: Option<String>,
    display_name: Option<String>,
    password: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    local_name: Option<String>,
    #[serde(default)]
    username: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct LookupInvitation {
    token: String,
}

pub(super) async fn lookup_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    Json(request): Json<LookupInvitation>,
) -> Result<Json<Value>, HostApiError> {
    match hosting.invitation_quota(&request.token).await? {
        Some(quota) => Ok(Json(json!({"quota": quota}))),
        None => Err(HostApiError::not_found(
            "the invitation is not valid or has expired",
        )),
    }
}

pub(super) async fn verify_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<VerifyInvitationRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .send_invitation_code(
            source,
            &request.token,
            &request.email,
            mail_locale(&headers),
        )
        .await?;
    Ok(Json(json!({
        "verification_required": hosting.verification_required(),
    })))
}

pub(super) async fn list_invitations(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<InvitationsResponse>, HostApiError> {
    let invitations = hosting.list_invitations(&authed.account).await?;
    Ok(Json(InvitationsResponse { invitations }))
}

pub(super) async fn create_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<CreateInvitationRequest>,
) -> Result<Json<CreatedInvitation>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (url, invitation) = hosting
        .create_invitation(&authed.account, request.quota)
        .await?;
    Ok(Json(CreatedInvitation { url, invitation }))
}

pub(super) async fn revoke_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such invitation"))?;
    if hosting.revoke_invitation(&authed.account, id).await? {
        Ok(StatusCode::NO_CONTENT.into_response())
    } else {
        Err(HostApiError::not_found("no such invitation"))
    }
}

pub(super) async fn redeem_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    Json(request): Json<RedeemInvitationRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    require_password_login(&hosting)?;
    let (account, token) = hosting
        .redeem_invitation(
            &request.token,
            request.email.as_deref(),
            request.username.as_deref(),
            request.display_name.as_deref().unwrap_or_default(),
            &request.password,
            request.code.as_deref(),
        )
        .await?;
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

pub(super) async fn accept_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AcceptInvitationRequest>,
) -> Result<Json<AcceptInvitationResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (account, consumed) = hosting
        .accept_invitation(&authed.account, &request.token)
        .await?;
    Ok(Json(AcceptInvitationResponse { account, consumed }))
}

pub(super) async fn lookup_space_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    Json(request): Json<LookupInvitation>,
) -> Result<Json<super::SpaceInvitationInfo>, HostApiError> {
    let viewer = hosting
        .session_from_cookie(&headers)
        .await
        .map(|(account, _)| account.id);
    let invitation = hosting
        .lookup_space_invitation(&request.token, viewer)
        .await?;
    Ok(Json(invitation))
}

pub(super) async fn verify_space_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<VerifySpaceInvitationRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let verification_required = hosting
        .request_space_invitation_code(
            source,
            &request.token,
            &request.email,
            mail_locale(&headers),
        )
        .await?;
    Ok(Json(
        json!({"verification_required": verification_required}),
    ))
}

pub(super) async fn register_space_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    Json(request): Json<RegisterSpaceInvitationRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    require_password_login(&hosting)?;
    let (display_name, local_name) = if hosting.policy.security.require_email {
        (
            request.display_name.clone().unwrap_or_default(),
            request.local_name.clone(),
        )
    } else {
        let local_name = request.username.clone().or(request.local_name.clone());
        let display_name = request
            .display_name
            .clone()
            .or_else(|| local_name.clone())
            .unwrap_or_default();
        (display_name, local_name)
    };
    let registration = hosting
        .register_space_invitation(
            &request.token,
            request.email.as_deref(),
            &display_name,
            &request.password,
            request.code.as_deref(),
            local_name.as_deref(),
        )
        .await?;
    match registration {
        SpaceInvitationRegistration::Complete {
            account,
            url,
            session_token,
        } => {
            let mut response = Json(SpaceInvitationComplete { account, url }).into_response();
            set_cookie(
                &mut response,
                hosting.session_cookie(&headers, &session_token),
            );
            Ok(response)
        }
        SpaceInvitationRegistration::NameTaken {
            account,
            session_token,
        } => {
            let HostApiError {
                status,
                code,
                message,
            } = HostApiError::name_taken();
            let mut response = (
                status,
                Json(json!({
                    "code": code,
                    "message": message,
                    "account": account_json(&account),
                })),
            )
                .into_response();
            set_cookie(
                &mut response,
                hosting.session_cookie(&headers, &session_token),
            );
            Ok(response)
        }
        SpaceInvitationRegistration::Pending {
            account,
            session_token,
        } => {
            let mut response = (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "code": neha_host_api::HostErrorCode::MemberProvisionPending,
                    "message": "the Space Owner is not ready; retry joining with the same Space name",
                    "account": account_json(&account),
                })),
            )
                .into_response();
            set_cookie(
                &mut response,
                hosting.session_cookie(&headers, &session_token),
            );
            Ok(response)
        }
    }
}

pub(super) async fn accept_space_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AcceptSpaceInvitationRequest>,
) -> Result<Json<UrlResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let url = hosting
        .accept_space_invitation(
            &authed.account,
            &authed.session,
            &request.token,
            request.display_name.as_deref(),
        )
        .await?;
    Ok(Json(UrlResponse { url }))
}

/// Lists the pending direct Space invitations addressed to the signed-in Account.
pub(super) async fn received_space_invitations(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<ReceivedSpaceInvitationsResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let invitations = hosting.received_space_invitations(&authed.account).await?;
    Ok(Json(ReceivedSpaceInvitationsResponse { invitations }))
}

/// Accepts one received direct invitation and answers the Space handoff URL.
pub(super) async fn accept_received_space_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    body: axum::body::Bytes,
) -> Result<Json<ReceivedSpaceInvitationAccepted>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("the invitation is not valid or has expired"))?;
    // An absent body and `{}` both keep the Account's default Space display
    // name; a client that predates the field keeps its old behavior.
    let request = if body.is_empty() {
        AcceptReceivedSpaceInvitationRequest::default()
    } else {
        serde_json::from_slice::<AcceptReceivedSpaceInvitationRequest>(&body)
            .map_err(|_| HostApiError::invalid("the accept request is not valid"))?
    };
    let accepted = hosting
        .accept_received_space_invitation(
            &authed.account,
            &authed.session,
            id,
            request.display_name.as_deref(),
        )
        .await?;
    Ok(Json(accepted))
}

/// Declines one received direct invitation.
pub(super) async fn decline_received_space_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("the invitation is not valid or has expired"))?;
    hosting
        .decline_received_space_invitation(&authed.account, id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Mints one one-time code that hands a Space invitation to a Desktop.
pub(super) async fn create_desktop_handoff(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<CreateDesktopHandoffRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let handoff = hosting
        .create_desktop_handoff(&authed.account, &request.token)
        .await?;
    let mut response = Json(json!({
        "code": handoff.code,
        "expires_in": handoff.expires_in,
    }))
    .into_response();
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// Redeems one Desktop handoff code into a Host Session and a Space URL.
pub(super) async fn redeem_desktop_handoff(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    Json(request): Json<RedeemDesktopHandoffRequest>,
) -> Result<Response, HostApiError> {
    // A Desktop's main process sends no `Origin`; a browser that found a code
    // still has to come from this deployment's origin.
    require_origin(&headers, &hosting)?;
    let redeemed = hosting.redeem_desktop_handoff(&request.code).await?;
    let mut response = Json(UrlResponse { url: redeemed.url }).into_response();
    set_cookie(
        &mut response,
        hosting.session_cookie(&headers, &redeemed.session_token),
    );
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    Ok(response)
}
