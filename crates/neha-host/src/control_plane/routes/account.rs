//! The signed-in Account's own credentials, email, Sessions, and profile.

use std::sync::Arc;

use axum::extract::{ConnectInfo, OriginalUri, Path as AxumPath, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use neha::id::Id;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    EmailChangeResponse, HostApiError, HostAuthed, HostMe, SessionView, account_json,
    committed_no_content, mail_locale, require_origin, set_cookie,
};

use crate::control_plane::{ControlPlane, EmailChangeOutcome};

use super::auth::require_password_login;

#[derive(Deserialize)]
pub(super) struct LogoutRequest {
    #[serde(default)]
    all: bool,
}

#[derive(Deserialize)]
pub(super) struct ChangePasswordRequest {
    #[serde(default)]
    current: String,
    new: String,
}

#[derive(Deserialize)]
pub(super) struct RequestPasswordReset {
    email: String,
}

#[derive(Deserialize)]
pub(super) struct ResetPassword {
    email: String,
    code: String,
    password: String,
}

#[derive(Deserialize)]
pub(super) struct VerifyAccountEmail {
    code: String,
}

#[derive(Deserialize)]
pub(super) struct RequestEmailChange {
    email: String,
    #[serde(default)]
    password: Option<String>,
    #[serde(default, alias = "totp")]
    authenticator: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ConfirmEmailChange {
    email: String,
    code: String,
}

pub(super) async fn request_password_reset(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<RequestPasswordReset>,
) -> Result<Json<Value>, HostApiError> {
    require_password_login(&hosting)?;
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .request_password_reset(source, &request.email, mail_locale(&headers))
        .await?;
    Ok(Json(json!({"sent": true})))
}

pub(super) async fn reset_password(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    Json(request): Json<ResetPassword>,
) -> Result<Response, HostApiError> {
    require_password_login(&hosting)?;
    require_origin(&headers, &hosting)?;
    let result = hosting
        .reset_password(&request.email, &request.code, &request.password)
        .await;
    let mut response = match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(super::HostingError::NotificationPending) => (
            StatusCode::ACCEPTED,
            Json(json!({"notification": "pending"})),
        )
            .into_response(),
        Err(error) => return Err(error.into()),
    };
    set_cookie(&mut response, hosting.clear_session_cookie(&headers));
    Ok(response)
}

pub(super) async fn change_password(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<ChangePasswordRequest>,
) -> Result<Response, HostApiError> {
    require_password_login(&hosting)?;
    require_origin(&headers, &hosting)?;
    let result = hosting
        .change_password(
            authed.account.id,
            authed.session.id,
            &request.current,
            &request.new,
        )
        .await;
    committed_no_content(result)
}

pub(super) async fn request_account_email_verification(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .send_account_email_code(source, &authed.account, mail_locale(&headers))
        .await?;
    Ok(Json(json!({"sent": true})))
}

pub(super) async fn verify_account_email(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<VerifyAccountEmail>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let account = hosting
        .verify_account_email(&authed.account, &request.code)
        .await?;
    Ok(Json(account_json(&account)))
}

pub(super) async fn request_email_change(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    authed: HostAuthed,
    Json(request): Json<RequestEmailChange>,
) -> Result<Json<EmailChangeResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let outcome = hosting
        .request_email_change(
            source,
            &authed.account,
            authed.session.id,
            &request.email,
            request.password.as_deref(),
            request.authenticator.as_deref(),
            mail_locale(&headers),
        )
        .await?;
    Ok(Json(match outcome {
        EmailChangeOutcome::CodeSent => EmailChangeResponse {
            sent: true,
            account: None,
        },
        EmailChangeOutcome::Changed(account) => EmailChangeResponse {
            sent: false,
            account: Some(account),
        },
    }))
}

pub(super) async fn confirm_email_change(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<ConfirmEmailChange>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    match hosting
        .confirm_email_change(
            &authed.account,
            authed.session.id,
            &request.email,
            &request.code,
            mail_locale(&headers),
        )
        .await
    {
        Ok(account) => Ok(Json(account_json(&account)).into_response()),
        Err(super::HostingError::NotificationPending) => Ok((
            StatusCode::ACCEPTED,
            Json(json!({"notification": "pending"})),
        )
            .into_response()),
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn logout(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    body: Option<Json<LogoutRequest>>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let result = if body.is_some_and(|Json(request)| request.all) {
        hosting
            .revoke_all_sessions(authed.account.id, authed.session.id)
            .await
    } else {
        hosting
            .revoke_session_for_account(authed.account.id, authed.session.id)
            .await
    };
    let mut response = match result {
        Ok(()) => Json(json!({"signed_out": true})).into_response(),
        Err(super::HostingError::NotificationPending) => (
            StatusCode::ACCEPTED,
            Json(json!({"notification": "pending"})),
        )
            .into_response(),
        Err(error) => return Err(error.into()),
    };
    set_cookie(&mut response, hosting.clear_session_cookie(&headers));
    Ok(response)
}

pub(super) async fn list_sessions(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<Vec<SessionView>>, HostApiError> {
    let sessions = hosting.sessions().sessions_for(authed.account.id).await?;
    let sessions = sessions
        .into_iter()
        .map(|session| SessionView {
            id: session.id,
            kind: session.kind,
            name: session.name,
            created_at: session.created_at,
            last_seen: session.last_seen,
            current: session.id == authed.session.id,
        })
        .collect();
    Ok(Json(sessions))
}

// This is deliberately not a flag on logout: an older host must never
// interpret the request as a sign-out of this client. Never clear its cookie.
pub(super) async fn revoke_other_sessions(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    committed_no_content(
        hosting
            .revoke_other_sessions(authed.account.id, authed.session.id)
            .await,
    )
}

pub(super) async fn revoke_session(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such session"))?;
    let result = hosting
        .revoke_session_for_account(authed.account.id, id)
        .await;
    committed_no_content(result)
}

pub(super) async fn me(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<HostMe>, HostApiError> {
    let has_authenticator = hosting.has_authenticator(authed.account.id).await?;
    let has_password = hosting.has_password(authed.account.id).await?;
    let has_passkey = hosting.has_passkey(authed.account.id).await?;
    Ok(Json(HostMe {
        account: authed.account,
        has_authenticator,
        has_password,
        has_passkey,
    }))
}

#[cfg(test)]
mod tests {
    use super::RequestEmailChange;

    #[test]
    fn email_change_accepts_authenticator_and_legacy_totp_alias() {
        let current: RequestEmailChange = serde_json::from_value(serde_json::json!({
            "email": "ada@example.com",
            "authenticator": "123456",
        }))
        .unwrap();
        assert_eq!(current.authenticator.as_deref(), Some("123456"));

        let legacy: RequestEmailChange = serde_json::from_value(serde_json::json!({
            "email": "ada@example.com",
            "totp": "654321",
        }))
        .unwrap();
        assert_eq!(legacy.authenticator.as_deref(), Some("654321"));
    }
}
