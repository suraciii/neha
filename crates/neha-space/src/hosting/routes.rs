//! The root domain: setup, sign-in, Your Spaces, and the files that render it.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, FromRequestParts, OriginalUri, Path as AxumPath, State};
use axum::http::header::{CONTENT_TYPE, ORIGIN, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, delete, get, patch, post};
use neha::id::Id;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::identity::SessionClient;

use super::{HostAccount, HostSession, Hosting, HostingError, SpaceInvitationRegistration};

/// Keeps account, invitation, and Member data out of shared HTTP caches.
async fn no_store_api(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let api = request.uri().path().starts_with("/api/host/");
    let mut response = next.run(request).await;
    if api {
        response
            .headers_mut()
            .insert("cache-control", HeaderValue::from_static("no-store"));
    }
    response
}

pub(super) fn router(hosting: Arc<Hosting>) -> Router {
    Router::new()
        .route("/healthz", get(health))
        .route("/readyz", get(health))
        .route("/api/host/config", get(config))
        .route("/api/host/setup", post(setup))
        .route("/api/host/login", post(login))
        .route("/api/host/password/request", post(request_password_reset))
        .route("/api/host/password/reset", post(reset_password))
        .route("/api/host/password/change", post(change_password))
        .route(
            "/api/host/email/verify/request",
            post(request_account_email_verification),
        )
        .route("/api/host/email/verify", post(verify_account_email))
        .route("/api/host/logout", post(logout))
        .route("/api/host/sessions", get(list_sessions))
        .route("/api/host/sessions/{id}", delete(revoke_session))
        .route("/api/host/me", get(me))
        .route(
            "/api/host/invitations",
            get(list_invitations).post(create_invitation),
        )
        .route("/api/host/invitations/accept", post(accept_invitation))
        .route("/api/host/invitations/lookup", post(lookup_invitation))
        .route("/api/host/invitations/verify", post(verify_invitation))
        .route("/api/host/invitations/redeem", post(redeem_invitation))
        .route("/api/host/invitations/{id}", delete(revoke_invitation))
        .route("/api/host/spaces", get(spaces).post(create_space))
        .route("/api/host/spaces/{id}", patch(rename_space))
        .route("/api/host/spaces/{id}/enter", post(enter))
        .route("/api/host/spaces/{id}/leave", post(leave))
        .route("/api/host/spaces/{id}/leave-impact", get(leave_impact))
        .route("/api/host/spaces/{id}/members", get(list_space_members))
        .route(
            "/api/host/spaces/{id}/members/{account_id}/remove",
            post(remove_space_member),
        )
        .route(
            "/api/host/spaces/{id}/members/{account_id}/remove-impact",
            get(remove_impact),
        )
        .route("/api/host/spaces/{id}/delete", post(delete_space))
        .route(
            "/api/host/spaces/{id}/invitations",
            post(create_space_invitation),
        )
        .route(
            "/api/host/spaces/{id}/space-invitations",
            get(list_space_invitations),
        )
        .route(
            "/api/host/spaces/{id}/space-invitations/{invitation_id}/revoke",
            post(revoke_space_invitation),
        )
        .route(
            "/api/host/space-invitations/lookup",
            post(lookup_space_invitation),
        )
        .route(
            "/api/host/space-invitations/verify",
            post(verify_space_invitation),
        )
        .route(
            "/api/host/space-invitations/register",
            post(register_space_invitation),
        )
        .route(
            "/api/host/space-invitations/accept",
            post(accept_space_invitation),
        )
        .route("/api/host/admin/accounts", get(admin_accounts))
        .route("/api/host/admin/accounts/{id}", patch(set_account_disabled))
        .route("/api/host/admin/spaces", get(admin_spaces))
        .route("/api/host/admin/spaces/{id}", patch(set_space_disabled))
        .route("/api/host/admin/spaces/{id}/restore", post(restore_space))
        .route(
            "/api/host/admin/spaces/release-address",
            post(release_address),
        )
        .route("/api/host/admin/invitations", get(list_invitations))
        .route("/api", any(api_not_found))
        .route("/api/", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .fallback(get(static_file))
        .layer(axum::middleware::from_fn(no_store_api))
        .with_state(hosting)
}

async fn health() -> &'static str {
    "ok"
}

async fn api_not_found() -> HostApiError {
    HostApiError::not_found("no such endpoint")
}

/// An error the root domain answers.
struct HostApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl HostApiError {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_argument",
            message: message.into(),
        }
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: message.into(),
        }
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "forbidden",
            message: message.into(),
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: message.into(),
        }
    }

    fn rate_limited(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "rate_limited",
            message: message.into(),
        }
    }

    fn service_unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "unavailable",
            message: message.into(),
        }
    }

    fn name_taken() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "name_taken",
            message: "choose another name for this Space".to_owned(),
        }
    }
}

impl From<HostingError> for HostApiError {
    fn from(error: HostingError) -> Self {
        match error {
            HostingError::Host(super::HostError::EmailTaken) => {
                Self::forbidden("that email is already registered")
            }
            HostingError::Host(super::HostError::UsernameTaken) => {
                Self::forbidden("that username is already registered")
            }
            HostingError::Host(super::HostError::AccountExists) => Self {
                status: StatusCode::CONFLICT,
                code: "account_exists",
                message: "an Account already uses that email; sign in to accept the invitation"
                    .to_owned(),
            },
            HostingError::Host(super::HostError::AddressTaken) => {
                Self::forbidden("that Space address is taken")
            }
            HostingError::Host(super::HostError::SpaceNotFound) => Self::not_found("no such Space"),
            HostingError::Host(super::HostError::SpaceOwnerCannotLeave) => {
                Self::forbidden("the Space Owner cannot leave")
            }
            HostingError::Host(super::HostError::MembershipCleanupPending) => Self {
                status: StatusCode::CONFLICT,
                code: "membership_cleanup_pending",
                message: super::HostError::MembershipCleanupPending.to_string(),
            },
            HostingError::Host(super::HostError::Quota) => {
                Self::forbidden("this Account has no Space left to create")
            }
            HostingError::Host(super::HostError::Capacity) => {
                Self::forbidden("this deployment has no Space capacity left")
            }
            HostingError::Host(super::HostError::AlreadyInitialized) => {
                Self::conflict("this deployment already has an account")
            }
            HostingError::Host(super::HostError::Invitation(message)) => Self::invalid(message),
            HostingError::Host(super::HostError::InvitationNotPending) => Self {
                status: StatusCode::CONFLICT,
                code: "invitation_not_pending",
                message: super::HostError::InvitationNotPending.to_string(),
            },
            HostingError::Forbidden(message) => Self::forbidden(message),
            HostingError::NotFound(message) => Self::not_found(message),
            HostingError::Host(super::HostError::ConfirmationMismatch)
            | HostingError::ConfirmationMismatch => Self {
                status: StatusCode::BAD_REQUEST,
                code: "confirmation_mismatch",
                message: "the Space name does not match".to_owned(),
            },
            HostingError::RestoreIncomplete => Self::conflict(
                "the Space could not be restored; it is still deleted and can be retried",
            ),
            HostingError::SpaceNameTaken => Self::name_taken(),
            HostingError::CleanupPending => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "cleanup_pending",
                message: "你已离开，清理将在后台完成".to_owned(),
            },
            HostingError::MemberRemovalCleanupPending => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "cleanup_pending",
                message: "成员已移除，清理将在后台完成".to_owned(),
            },
            HostingError::Host(super::HostError::Token) => {
                Self::invalid("the setup token is not valid or has expired")
            }
            HostingError::Message(message) if message == super::EMAIL_UNCONFIGURED => {
                Self::service_unavailable(message)
            }
            HostingError::Message(message)
                if message.starts_with("the email code is not valid") =>
            {
                Self {
                    status: StatusCode::BAD_REQUEST,
                    code: "invalid_email_code",
                    message,
                }
            }
            HostingError::Host(super::HostError::Invalid(message))
            | HostingError::Message(message) => Self::invalid(message),
            HostingError::RateLimited => Self::rate_limited("too many requests"),
            HostingError::FreezeIncomplete(message) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "freeze_incomplete",
                message,
            },
            HostingError::UnfreezeIncomplete(message) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "unfreeze_incomplete",
                message,
            },
            HostingError::Unavailable(_) => Self::internal("the Space could not be opened"),
            HostingError::NotificationPending => Self {
                status: StatusCode::ACCEPTED,
                code: "notification_pending",
                message: "the Space notification is pending".to_owned(),
            },
            HostingError::DirectoryUnavailable => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "space_directory_unavailable",
                message: "the Space directory is unavailable; try again".to_owned(),
            },
            HostingError::AccountDirectoryUnavailable(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "account_directory_unavailable",
                message: "the Account Space directory is unavailable; try again".to_owned(),
            },
            other => {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.request.failed",
                    error = %other,
                    "a hosting request failed"
                );
                Self::internal("the deployment hit an internal error")
            }
        }
    }
}

impl IntoResponse for HostApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"code": self.code, "message": self.message})),
        )
            .into_response()
    }
}

impl From<super::HostError> for HostApiError {
    fn from(error: super::HostError) -> Self {
        HostingError::Host(error).into()
    }
}

/// The root session a request carries.
struct HostAuthed {
    account: HostAccount,
    session: HostSession,
}

impl FromRequestParts<Arc<Hosting>> for HostAuthed {
    type Rejection = HostApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        hosting: &Arc<Hosting>,
    ) -> Result<Self, Self::Rejection> {
        let Some((account, session)) = hosting.session_from_cookie(&parts.headers).await else {
            return Err(HostApiError::unauthorized(
                "sign in to the deployment first",
            ));
        };
        Ok(Self { account, session })
    }
}

#[derive(Deserialize)]
struct SetupRequest {
    token: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    password: String,
}

#[derive(Deserialize)]
struct LoginRequest {
    identifier: Option<String>,
    #[serde(default)]
    email: Option<String>,
    password: String,
    #[serde(default)]
    client: LoginClient,
}

#[derive(Deserialize)]
struct LoginClient {
    #[serde(default = "default_client_kind")]
    kind: String,
    #[serde(default)]
    name: String,
}

impl Default for LoginClient {
    fn default() -> Self {
        Self {
            kind: default_client_kind(),
            name: String::new(),
        }
    }
}

fn default_client_kind() -> String {
    "browser".to_owned()
}

impl From<LoginClient> for SessionClient {
    fn from(client: LoginClient) -> Self {
        Self::new(&client.kind, &client.name)
    }
}

#[derive(Deserialize)]
struct LogoutRequest {
    #[serde(default)]
    all: bool,
}

#[derive(Deserialize)]
struct ChangePasswordRequest {
    current: String,
    new: String,
}

#[derive(Deserialize)]
struct RequestPasswordReset {
    email: String,
}

#[derive(Deserialize)]
struct ResetPassword {
    email: String,
    code: String,
    password: String,
}

#[derive(Deserialize)]
struct VerifyAccountEmail {
    code: String,
}

#[derive(Deserialize)]
struct CreateSpaceRequest {
    name: String,
    #[serde(default)]
    address: Option<String>,
}

#[derive(Deserialize)]
struct CreateSpaceInvitationRequest {
    #[serde(default)]
    label: Option<String>,
}

#[derive(Deserialize)]
struct RenameSpaceRequest {
    name: String,
}

#[derive(Deserialize)]
struct DeleteSpaceRequest {
    name: String,
}

#[derive(Deserialize)]
struct SetDisabledRequest {
    disabled: bool,
}

#[derive(Deserialize)]
struct ReleaseAddressRequest {
    address: String,
}

#[derive(Deserialize)]
struct CreateInvitationRequest {
    quota: u32,
}

#[derive(Deserialize)]
struct RedeemInvitationRequest {
    token: String,
    email: String,
    display_name: String,
    password: String,
    #[serde(default)]
    code: Option<String>,
}

#[derive(Deserialize)]
struct VerifyInvitationRequest {
    token: String,
    email: String,
}

#[derive(Deserialize)]
struct AcceptInvitationRequest {
    token: String,
}

#[derive(Deserialize)]
struct AcceptSpaceInvitationRequest {
    token: String,
    #[serde(default)]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct VerifySpaceInvitationRequest {
    token: String,
    email: String,
}

#[derive(Deserialize)]
struct RegisterSpaceInvitationRequest {
    token: String,
    email: String,
    display_name: String,
    password: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    local_name: Option<String>,
}

#[derive(Deserialize)]
struct LookupInvitation {
    token: String,
}

async fn lookup_invitation(
    State(hosting): State<Arc<Hosting>>,
    Json(request): Json<LookupInvitation>,
) -> Result<Json<Value>, HostApiError> {
    match hosting.invitation_quota(&request.token).await? {
        Some(quota) => Ok(Json(json!({"quota": quota}))),
        None => Err(HostApiError::not_found(
            "the invitation is not valid or has expired",
        )),
    }
}

async fn verify_invitation(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<VerifyInvitationRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .send_invitation_code(source, &request.token, &request.email)
        .await?;
    Ok(Json(json!({
        "verification_required": hosting.verification_required(),
    })))
}

fn account_json(account: &HostAccount) -> Value {
    json!({
        "id": account.id,
        "email": account.email,
        "username": account.username,
        "email_verified": account.email_verified,
        "display_name": account.display_name,
        "is_operator": account.is_operator,
        "space_quota": account.space_quota,
        "status": account.status,
        "created_at": account.created_at,
    })
}

fn admin_space_json(space: &super::HostSpace, owner_email: &str) -> Value {
    json!({
        "id": space.id,
        "address": space.address,
        "name": space.name,
        "owner_email": owner_email,
        "status": space.status,
        "created_at": space.created_at,
        "deleted_at": space.deleted_at,
    })
}

fn set_cookie(response: &mut Response, cookie: String) {
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
}

/// Refuses a browser request whose Origin names another site.
fn require_admin_origin(headers: &HeaderMap, hosting: &Hosting) -> Result<(), HostApiError> {
    let Some(origin) = headers.get(ORIGIN).and_then(|value| value.to_str().ok()) else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    if origin.trim_end_matches('/') == hosting.public_origin().as_str() {
        return Ok(());
    }
    Err(HostApiError::forbidden(
        "the request did not come from this deployment",
    ))
}

fn require_origin(headers: &HeaderMap, hosting: &Hosting) -> Result<(), HostApiError> {
    let Some(origin) = headers.get(ORIGIN).and_then(|value| value.to_str().ok()) else {
        return Ok(());
    };
    if origin.trim_end_matches('/') == hosting.public_origin().as_str() {
        return Ok(());
    }
    Err(HostApiError::forbidden(
        "the request did not come from this deployment",
    ))
}

async fn config(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
) -> Result<Json<Value>, HostApiError> {
    let initialized = hosting.initialized().await?;
    let account = if initialized {
        hosting
            .session_from_cookie(&headers)
            .await
            .map(|(account, _)| account_json(&account))
    } else {
        None
    };
    let default_space_id = hosting.default_space_id().await?;
    let ux_mode = match hosting.policy.ux_mode {
        crate::config::UxMode::Single => "single",
        crate::config::UxMode::Multi => "multi",
    };
    let address_mode = match &hosting.policy.address_mode {
        crate::config::AddressMode::SingleOrigin { .. } => "single_origin",
        crate::config::AddressMode::Subdomain { .. } => "subdomain",
    };
    Ok(Json(json!({
        "initialized": initialized,
        "ux_mode": ux_mode,
        "address_mode": address_mode,
        "require_email": hosting.policy.security.require_email,
        "email_delivery": hosting.mailer().is_some(),
        "passkey_enabled": passkey_enabled(&hosting.public_origin()),
        "default_space_id": default_space_id,
        "root_origin": hosting.public_origin(),
        "domain": hosting.domain(),
        "origin": hosting.public_origin(),
        "email_verification": hosting.verification_required(),
        "account": account,
    })))
}

fn passkey_enabled(origin: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    crate::passkey::ceremony_origin(&url)
}

async fn setup(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    Json(request): Json<SetupRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    if request.password.len() < crate::identity::MIN_PASSWORD_BYTES {
        return Err(HostApiError::invalid("a password is at least 8 characters"));
    }
    let (account, token) = hosting
        .setup_operator(
            &request.token,
            request.email.as_deref(),
            request.username.as_deref(),
            request.display_name.as_deref().unwrap_or_default(),
            &request.password,
        )
        .await?;
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&token));
    Ok(response)
}

async fn login(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<LoginRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let identifier = request
        .identifier
        .as_deref()
        .or(request.email.as_deref())
        .ok_or_else(|| HostApiError::invalid("enter your sign-in identifier"))?;
    let Some((account, token)) = hosting
        .login(source, identifier, &request.password, request.client.into())
        .await?
    else {
        return Err(HostApiError::unauthorized(
            "the email or password is not correct",
        ));
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&token));
    Ok(response)
}

async fn request_password_reset(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<RequestPasswordReset>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .request_password_reset(source, &request.email)
        .await?;
    Ok(Json(json!({"sent": true})))
}

async fn reset_password(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    Json(request): Json<ResetPassword>,
) -> Result<Response, HostApiError> {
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
    set_cookie(&mut response, hosting.clear_session_cookie());
    Ok(response)
}

async fn change_password(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<ChangePasswordRequest>,
) -> Result<Response, HostApiError> {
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

async fn request_account_email_verification(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .send_account_email_code(source, &authed.account)
        .await?;
    Ok(Json(json!({"sent": true})))
}

async fn verify_account_email(
    State(hosting): State<Arc<Hosting>>,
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

async fn logout(
    State(hosting): State<Arc<Hosting>>,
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
    set_cookie(&mut response, hosting.clear_session_cookie());
    Ok(response)
}

async fn list_sessions(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    let sessions = hosting.store().sessions_for(authed.account.id).await?;
    let sessions: Vec<Value> = sessions
        .into_iter()
        .map(|session| {
            json!({
                "id": session.id,
                "kind": session.kind,
                "name": session.name,
                "createdAt": session.created_at,
                "lastSeen": session.last_seen,
                "current": session.id == authed.session.id,
            })
        })
        .collect();
    Ok(Json(json!(sessions)))
}

async fn revoke_session(
    State(hosting): State<Arc<Hosting>>,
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

fn committed_no_content(result: Result<(), super::HostingError>) -> Result<Response, HostApiError> {
    match result {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(super::HostingError::NotificationPending) => Ok((
            StatusCode::ACCEPTED,
            Json(json!({"notification": "pending"})),
        )
            .into_response()),
        Err(error) => Err(error.into()),
    }
}

async fn me(authed: HostAuthed) -> Json<Value> {
    Json(account_json(&authed.account))
}

async fn admin_accounts(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    let accounts = hosting.admin_accounts(&authed.account).await?;
    let accounts: Vec<Value> = accounts.iter().map(account_json).collect();
    Ok(Json(json!({"accounts": accounts})))
}

async fn set_account_disabled(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetDisabledRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let account = hosting
        .set_account_disabled(&authed.account, id, request.disabled)
        .await?;
    Ok(Json(account_json(&account)))
}

async fn admin_spaces(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    let spaces = hosting.admin_spaces(&authed.account).await?;
    let spaces: Vec<Value> = spaces
        .iter()
        .map(|(space, owner_email)| admin_space_json(space, owner_email))
        .collect();
    Ok(Json(json!({"spaces": spaces})))
}

async fn set_space_disabled(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetDisabledRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let space = hosting
        .set_space_disabled(&authed.account, id, request.disabled)
        .await?;
    let owner = hosting
        .store()
        .account(space.owner_account_id)
        .await?
        .ok_or(HostingError::NotFound("no such Account"))?;
    Ok(Json(admin_space_json(
        &space,
        owner
            .email
            .as_deref()
            .or(owner.username.as_deref())
            .unwrap_or_default(),
    )))
}

async fn restore_space(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.restore_deleted_space(&authed.account, id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn release_address(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<ReleaseAddressRequest>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    hosting
        .release_sealed_address(&authed.account, &request.address)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_invitations(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    let invitations = hosting.list_invitations(&authed.account).await?;
    Ok(Json(json!({"invitations": invitations})))
}

async fn create_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<CreateInvitationRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (url, invitation) = hosting
        .create_invitation(&authed.account, request.quota)
        .await?;
    Ok(Json(json!({"url": url, "invitation": invitation})))
}

async fn revoke_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    hosting.sync_open_directories().await?;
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

async fn redeem_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    Json(request): Json<RedeemInvitationRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (account, token) = hosting
        .redeem_invitation(
            &request.token,
            &request.email,
            &request.display_name,
            &request.password,
            request.code.as_deref(),
        )
        .await?;
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&token));
    Ok(response)
}

async fn accept_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AcceptInvitationRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (account, consumed) = hosting
        .accept_invitation(&authed.account, &request.token)
        .await?;
    Ok(Json(
        json!({"account": account_json(&account), "consumed": consumed}),
    ))
}

async fn spaces(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    let spaces = hosting
        .store()
        .spaces_for_account(authed.account.id)
        .await?;
    let mut views = Vec::with_capacity(spaces.len());
    for space in spaces {
        hosting.sync_space(&space).await?;
        let role = hosting
            .store()
            .space_role(space.id, authed.account.id)
            .await?;
        let mut value = json!(space);
        if let Some(object) = value.as_object_mut() {
            object.insert("role".to_owned(), json!(role));
        }
        views.push(value);
    }
    Ok(Json(json!({"spaces": views})))
}

async fn create_space(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<CreateSpaceRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let space = hosting
        .create_space(&authed.account, &request.name, request.address.as_deref())
        .await?;
    Ok(Json(json!({"space": space})))
}

async fn rename_space(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<RenameSpaceRequest>,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting
        .rename_space(&authed.account, id, &request.name)
        .await?;
    Ok(Json(json!({"renamed": true})))
}

async fn enter(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let url = hosting
        .enter_space(&authed.account, &authed.session, id)
        .await?;
    Ok(Json(json!({"url": url})))
}

async fn leave_impact(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let impact = hosting.leave_impact(&authed.account, id).await?;
    Ok(Json(json!(impact)))
}

async fn remove_impact(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, account_id)): AxumPath<(String, String)>,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let target: Id = account_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Member"))?;
    let impact = hosting.remove_impact(&authed.account, id, target).await?;
    Ok(Json(json!(impact)))
}

async fn leave(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.leave_space(&authed.account, id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_space_members(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let members = hosting.space_members(&authed.account, id).await?;
    Ok(Json(json!({"members": members})))
}

async fn remove_space_member(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, account_id)): AxumPath<(String, String)>,
) -> Result<Response, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let account_id: Id = account_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Member"))?;
    hosting.sync_space_id(id).await?;
    hosting
        .remove_space_member(&authed.account, id, account_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn delete_space(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<DeleteSpaceRequest>,
) -> Result<Response, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting
        .delete_space(&authed.account, id, &request.name)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn create_space_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let label = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<CreateSpaceInvitationRequest>(&body)
            .map_err(|_| HostApiError::invalid("invalid JSON body"))?
            .label
    };
    let (url, invitation) = hosting
        .create_space_invitation(&authed.account, id, label.as_deref())
        .await?;
    Ok(Json(json!({"url": url, "invitation": invitation})))
}

async fn list_space_invitations(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let invitations = hosting.list_space_invitations(&authed.account, id).await?;
    Ok(Json(json!({"invitations": invitations})))
}

async fn revoke_space_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, invitation_id)): AxumPath<(String, String)>,
) -> Result<Response, HostApiError> {
    hosting.sync_open_directories().await?;
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let invitation_id: Id = invitation_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such invitation"))?;
    hosting.sync_space_id(id).await?;
    hosting
        .revoke_space_invitation(&authed.account, id, invitation_id)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn lookup_space_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    Json(request): Json<LookupInvitation>,
) -> Result<Json<Value>, HostApiError> {
    let viewer = hosting
        .session_from_cookie(&headers)
        .await
        .map(|(account, _)| account.id);
    let invitation = hosting
        .lookup_space_invitation(&request.token, viewer)
        .await?;
    Ok(Json(json!(invitation)))
}

async fn verify_space_invitation(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<VerifySpaceInvitationRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let verification_required = hosting
        .request_space_invitation_code(source, &request.token, &request.email)
        .await?;
    Ok(Json(
        json!({"verification_required": verification_required}),
    ))
}

async fn register_space_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    Json(request): Json<RegisterSpaceInvitationRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let registration = hosting
        .register_space_invitation(
            &request.token,
            &request.email,
            &request.display_name,
            &request.password,
            request.code.as_deref(),
            request.local_name.as_deref(),
        )
        .await?;
    match registration {
        SpaceInvitationRegistration::Complete {
            account,
            url,
            session_token,
        } => {
            let mut response =
                Json(json!({"account": account_json(&account), "url": url})).into_response();
            set_cookie(&mut response, hosting.session_cookie(&session_token));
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
            set_cookie(&mut response, hosting.session_cookie(&session_token));
            Ok(response)
        }
    }
}

async fn accept_space_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AcceptSpaceInvitationRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let url = hosting
        .accept_space_invitation(
            &authed.account,
            &authed.session,
            &request.token,
            request.display_name.as_deref(),
        )
        .await?;
    Ok(Json(json!({"url": url})))
}

async fn static_file(State(hosting): State<Arc<Hosting>>, uri: Uri) -> Response {
    let Some(configured) = hosting.ui() else {
        return HostApiError::not_found("no browser client is configured").into_response();
    };
    let Ok(root) = tokio::fs::canonicalize(configured).await else {
        return HostApiError::not_found("the browser client is missing").into_response();
    };
    let requested = uri.path().trim_start_matches('/');
    let requested = if requested.is_empty()
        || requested == "setup"
        || requested == "login"
        || requested == "invite"
        || requested == "space-invite"
        || requested == "admin"
        || requested == "reset"
    {
        PathBuf::from("host.html")
    } else {
        PathBuf::from(requested)
    };
    if requested.is_absolute()
        || requested
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return HostApiError::not_found("no such file").into_response();
    }
    let target = root.join(&requested);
    let target = match tokio::fs::canonicalize(&target).await {
        Ok(target) if target.starts_with(&root) && target.is_file() => target,
        _ if requested.extension().is_some() => {
            return HostApiError::not_found("no such file").into_response();
        }
        _ => match tokio::fs::canonicalize(root.join("host.html")).await {
            Ok(index) if index.starts_with(&root) && index.is_file() => index,
            _ => return HostApiError::not_found("the browser client is missing").into_response(),
        },
    };
    let Ok(bytes) = tokio::fs::read(&target).await else {
        return HostApiError::not_found("no such file").into_response();
    };
    let content_type = content_type(&target);
    let cache = if target
        .strip_prefix(&root)
        .is_ok_and(|relative| relative.starts_with("assets"))
    {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut response = ([(CONTENT_TYPE, content_type)], bytes).into_response();
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static(cache));
    response.headers_mut().insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'self'; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; \
             form-action 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; font-src 'self'; manifest-src 'self'; worker-src 'none'; \
             connect-src 'self'",
        ),
    );
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        "referrer-policy",
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    response
        .headers_mut()
        .insert("x-frame-options", HeaderValue::from_static("DENY"));
    response
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") | Some("map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
