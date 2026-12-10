//! The root domain: setup, sign-in, Your Spaces, and the files that render it.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, FromRequestParts, OriginalUri, Path as AxumPath, Query, State};
use axum::http::header::{CONTENT_TYPE, ORIGIN, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, delete, get, patch, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;
use ts_rs::TS;

use crate::identity::SessionClient;

use super::{
    AdminCatalogVendor, AdminCreditsOverview, AdminModelView, AdminPreviewModelView,
    AdminProviderView, AdminSpaceCreditDetail, DEFAULT_SPACE_INVITATION_MAX_USES, EmailOtpOutcome,
    HostAccount, HostDeploymentConfig, HostInvitation, HostSession, HostSpace,
    HostSpaceInvitationSummary, Hosting, HostingError, SpaceInvitationRegistration,
};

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

/// Seeds the debug lock-order root for one Hosting request.
///
/// A Hosting handler may open a Space in-process and take its command-plane
/// locks; the request task enters the root so those acquisitions are checked.
/// It is compiled only in debug and test builds, so a release request pays no
/// layer for a stack that is compiled out. A task the handler spawns does not
/// inherit the root and seeds itself.
#[cfg(any(debug_assertions, test, feature = "test-support"))]
async fn lock_order_root(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    crate::commands::command_root(next.run(request)).await
}

pub(super) fn router(hosting: Arc<Hosting>) -> Router {
    let router = Router::new()
        .route("/healthz", get(health))
        .route("/readyz", get(health))
        .route("/api/host/config", get(config))
        .route("/api/host/setup", post(setup))
        .route("/api/host/login", post(login))
        .route("/api/host/login/totp", post(login_totp))
        .route("/api/host/login/code/request", post(request_email_otp))
        .route("/api/host/login/code/verify", post(verify_email_otp))
        .route("/api/host/register", post(register_open))
        .route("/api/host/passkeys", get(list_passkeys))
        .route(
            "/api/host/passkeys/register/start",
            post(start_passkey_registration),
        )
        .route(
            "/api/host/passkeys/register/finish",
            post(finish_passkey_registration),
        )
        .route("/api/host/passkeys/login/start", post(start_passkey_login))
        .route(
            "/api/host/passkeys/login/finish",
            post(finish_passkey_login),
        )
        .route(
            "/api/host/passkeys/{id}",
            patch(rename_passkey).delete(remove_passkey),
        )
        .route("/api/host/authenticator/start", post(start_authenticator))
        .route(
            "/api/host/authenticator/confirm",
            post(confirm_authenticator),
        )
        .route("/api/host/authenticator/remove", post(remove_authenticator))
        .route(
            "/api/host/admin/accounts/{id}/reset-authenticator",
            post(reset_authenticator),
        )
        .route("/api/host/devices/login", post(start_device_login))
        .route("/api/host/devices/login/{device}", post(poll_device_login))
        .route("/api/host/devices/preview", post(preview_device_login))
        .route("/api/host/devices/approve", post(approve_device_login))
        .route("/api/host/devices/deny", post(deny_device_login))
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
        .route(
            "/api/host/admin/admission",
            get(admin_get_admission).patch(admin_update_admission),
        )
        .route("/api/host/admin/invitations", get(list_invitations))
        .route("/api/host/admin/catalog", get(admin_billing_catalog))
        .route(
            "/api/host/admin/providers",
            get(admin_list_deployment_providers).post(admin_add_deployment_provider),
        )
        .route(
            "/api/host/admin/providers/preview",
            post(admin_preview_deployment_provider_models),
        )
        .route(
            "/api/host/admin/providers/{id}",
            delete(admin_delete_deployment_provider),
        )
        .route("/api/host/admin/models", get(admin_list_deployment_models))
        .route(
            "/api/host/admin/models/{id}",
            patch(admin_update_deployment_model),
        )
        .route(
            "/api/host/admin/billing/config",
            patch(admin_update_billing_config),
        )
        .route("/api/host/admin/credits", get(admin_list_space_credits))
        .route(
            "/api/host/admin/credits/{id}",
            get(admin_space_credit_detail).patch(admin_set_space_credit_suspended),
        )
        .route(
            "/api/host/admin/credits/{id}/grant",
            post(admin_grant_space_credit),
        )
        .route(
            "/api/host/admin/credits/{id}/revoke",
            post(admin_revoke_space_credit),
        )
        .route("/api/host/admin/usage", get(admin_deployment_usage))
        .route("/api", any(api_not_found))
        .route("/api/", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found));
    let router = if hosting.single_origin() {
        router.route("/metrics", get(hosting_metrics))
    } else {
        router
    };
    let router = router
        .fallback(get(static_file))
        .layer(axum::middleware::from_fn(no_store_api));
    // The lock-order handler exists only under this cfg; a release build
    // cannot install it and stays on the direct request path.
    #[cfg(any(debug_assertions, test, feature = "test-support"))]
    let router = router.layer(axum::middleware::from_fn(lock_order_root));
    router.with_state(hosting)
}

async fn health() -> &'static str {
    "ok"
}

async fn hosting_metrics(headers: HeaderMap) -> Response {
    let Some(expected) = crate::metrics::token() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let supplied = crate::credentials::request_credential(&headers)
        .ok()
        .flatten()
        .unwrap_or("");
    let authorized = supplied.len() == expected.len()
        && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()));
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let instruments = crate::metrics::install();
    instruments.scrape();
    match instruments.render() {
        Ok(body) => (
            [
                (CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8"),
                (axum::http::header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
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

    fn password_too_short() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "password_too_short",
            message: "a password is at least 8 characters".to_owned(),
        }
    }

    fn invalid_current_password() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_current_password",
            message: "the current password is not correct".to_owned(),
        }
    }

    fn invalid_email() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_email",
            message: "enter an email address, such as you@example.com".to_owned(),
        }
    }

    fn invalid_username(message: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_username",
            message: message.to_owned(),
        }
    }

    fn invalid_display_name() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_display_name",
            message: "a display name is 1 to 64 characters".to_owned(),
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
            HostingError::Host(super::HostError::SessionEnded) => {
                Self::unauthorized("this session was removed")
            }
            HostingError::Host(super::HostError::PasskeyMissing) => {
                Self::not_found("no such passkey")
            }
            HostingError::Host(super::HostError::PasskeyLimit) => {
                Self::conflict("this Account holds as many passkeys as it may")
            }
            HostingError::Host(super::HostError::PasskeyTaken) => {
                Self::conflict("that passkey is already registered")
            }
            HostingError::Host(super::HostError::InvalidCode)
            | HostingError::Host(super::HostError::AuthenticatorRequired) => {
                Self::unauthorized("the sign-in was refused")
            }
            HostingError::Host(super::HostError::DeviceNotFound) => {
                Self::not_found("no such device login")
            }
            HostingError::Host(super::HostError::DeviceCapacity) => {
                Self::rate_limited("too many device logins are waiting")
            }
            HostingError::Host(super::HostError::TokenTaken) => {
                Self::conflict("that token is already in use")
            }
            HostingError::Unauthorized(message) => Self::unauthorized(message),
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
            HostingError::RegistrationClosed => Self {
                status: StatusCode::FORBIDDEN,
                code: "registration_closed",
                message: "open registration is closed; join with an invitation".to_owned(),
            },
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
            HostingError::PasswordTooShort => Self::password_too_short(),
            HostingError::InvalidCurrentPassword => Self::invalid_current_password(),
            HostingError::Host(super::HostError::InvalidEmail) => Self::invalid_email(),
            HostingError::Host(super::HostError::InvalidUsername(message)) => {
                Self::invalid_username(message)
            }
            HostingError::Host(super::HostError::InvalidDisplayName) => {
                Self::invalid_display_name()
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
            HostingError::Host(super::HostError::InsufficientCredit) => {
                Self::invalid("cannot revoke more than the Space's remaining credit")
            }
            HostingError::RateLimited => Self::rate_limited("too many requests"),
            HostingError::SchemaUpgradeRequired => Self {
                status: StatusCode::CONFLICT,
                code: "schema_upgrade_required",
                message: "Authenticator enrollment requires the completed Host schema upgrade"
                    .to_owned(),
            },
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
            HostingError::MemberProvisionPending => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "member_provision_pending",
                message: "the Space Owner is not ready; retry joining with the same Space name"
                    .to_owned(),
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
        let authenticated = match crate::credentials::request_credential(&parts.headers) {
            Ok(Some(token)) => hosting
                .store()
                .authenticate(&super::store::hash_token(token))
                .await
                .ok()
                .flatten(),
            Ok(None) => hosting.session_from_cookie(&parts.headers).await,
            Err(()) => {
                return Err(HostApiError::unauthorized(
                    "sign in to the deployment first",
                ));
            }
        };
        let Some((account, session)) = authenticated else {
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
struct PasskeyLoginStart {
    identifier: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyLoginFinish {
    challenge: String,
    credential: webauthn_rs::prelude::PublicKeyCredential,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyRegisterFinish {
    challenge: String,
    credential: webauthn_rs::prelude::RegisterPublicKeyCredential,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct PasskeyRename {
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyOptions<T> {
    challenge: String,
    options: T,
}

#[derive(Deserialize)]
struct AuthenticatorCode {
    code: String,
}

#[derive(Deserialize)]
struct AuthenticatorLogin {
    challenge: String,
    code: String,
}

#[derive(Deserialize)]
struct DeviceLoginStart {
    client: String,
    token_hash: String,
    poll_hash: String,
}

#[derive(Deserialize)]
struct DeviceLoginPoll {
    secret: String,
}

#[derive(Deserialize)]
struct DeviceCode {
    code: String,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum DeviceLoginReply {
    Pending,
    Approved { account: Value },
    Denied,
}

#[derive(Deserialize)]
struct LogoutRequest {
    #[serde(default)]
    all: bool,
}

#[derive(Deserialize)]
struct ChangePasswordRequest {
    #[serde(default)]
    current: String,
    new: String,
}

#[derive(Deserialize)]
struct RequestEmailOtpRequest {
    email: String,
}

#[derive(Deserialize)]
struct VerifyEmailOtpRequest {
    email: String,
    code: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    client: LoginClient,
}

#[derive(Deserialize)]
struct OpenRegisterRequest {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    password: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    client: LoginClient,
}

#[derive(Deserialize)]
struct AdminAdmissionPatch {
    #[serde(default)]
    registration_mode: Option<crate::config::RegistrationMode>,
    #[serde(default)]
    default_space_quota: Option<u32>,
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
    #[serde(default)]
    max_uses: Option<u32>,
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

/// The Deployment's public configuration, and the signed-in Account when one exists.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DeploymentConfig {
    pub initialized: bool,
    pub ux_mode: String,
    pub address_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<String>,
    pub require_email: bool,
    pub email_delivery: bool,
    pub email_otp_enabled: bool,
    pub registration_mode: crate::config::RegistrationMode,
    pub default_space_quota: u32,
    pub passkey_enabled: bool,
    pub default_space_id: Option<Id>,
    pub root_origin: String,
    pub domain: String,
    pub origin: String,
    pub email_verification: bool,
    pub account: Option<HostAccount>,
}

/// The signed-in Account plus the security facts its account page reads.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostMe {
    #[serde(flatten)]
    pub account: HostAccount,
    pub has_authenticator: bool,
    pub has_password: bool,
}

/// The one-time Authenticator enrollment a client scans or types.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AuthenticatorSetup {
    pub uri: String,
    pub secret: String,
    pub algorithm: String,
    pub digits: u32,
    pub period: u32,
}

/// The Account a terminal device code was approved for.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct DeviceApprovalResponse {
    pub account: HostAccount,
    pub already_bound: bool,
}

/// One Account row in the Operator's account list.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAccountView {
    #[serde(flatten)]
    pub account: HostAccount,
    pub has_authenticator: bool,
}

/// One Space Member as the Space Owner's member listing reports it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostSpaceMemberView {
    pub account_id: Id,
    pub email: Option<String>,
    pub username: Option<String>,
    pub display_name: String,
    pub role: String,
    pub joined_at: i64,
    pub has_authenticator: bool,
}

/// The Space Owner's member listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct HostSpaceMembersResponse {
    pub members: Vec<HostSpaceMemberView>,
}

/// The Operator's account listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminAccountsResponse {
    pub accounts: Vec<AdminAccountView>,
}

/// One Space in the signed-in Account's Space list.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceView {
    #[serde(flatten)]
    pub space: HostSpace,
    pub role: Option<String>,
    pub url: String,
}

/// The signed-in Account's Space listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpacesResponse {
    pub spaces: Vec<SpaceView>,
}

/// The answer that creates one Space.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct CreatedSpaceResponse {
    pub space: HostSpace,
}

/// One Space row in the Operator's Space list.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpaceView {
    pub id: Id,
    pub address: String,
    pub name: String,
    pub owner_email: String,
    pub status: String,
    pub created_at: i64,
    pub deleted_at: Option<i64>,
}

/// The Operator's Space listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminSpacesResponse {
    pub spaces: Vec<AdminSpaceView>,
}

/// One signed-in client as the Account security page lists it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: Id,
    pub kind: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
    pub current: bool,
}

/// One Account invitation and its one-time link.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct CreatedInvitation {
    pub url: String,
    pub invitation: HostInvitation,
}

/// The Operator's Account invitation listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct InvitationsResponse {
    pub invitations: Vec<HostInvitation>,
}

/// One Space invitation and its one-time link, when the answer creates it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct CreatedSpaceInvitation {
    pub url: String,
    pub invitation: super::HostSpaceInvitation,
}

/// The Owner's Space invitation listing.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceInvitationsResponse {
    pub invitations: Vec<HostSpaceInvitationSummary>,
}

/// The Deployment hosted Provider listing and its billing configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProvidersResponse {
    pub config: HostDeploymentConfig,
    pub providers: Vec<AdminProviderView>,
}

/// The Deployment hosted Model listing and its billing configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminModelsResponse {
    pub config: HostDeploymentConfig,
    pub models: Vec<AdminModelView>,
}

/// The catalog vendors a Deployment Provider can connect.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminCatalogResponse {
    pub vendors: Vec<AdminCatalogVendor>,
}

/// The answer that connects one Deployment hosted Provider.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminProviderCreatedResponse {
    pub provider: AdminProviderView,
    pub models: Vec<AdminModelView>,
}

/// The Models one endpoint listed in a read-only preview.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminPreviewModelsResponse {
    pub models: Vec<AdminPreviewModelView>,
}

/// The answer that updates one Deployment hosted Model.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AdminModelUpdatedResponse {
    pub model: AdminModelView,
}

/// The Deployment billing configuration.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct BillingConfigResponse {
    pub config: HostDeploymentConfig,
}

/// The answer that accepts an Account invitation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct AcceptInvitationResponse {
    pub account: HostAccount,
    pub consumed: bool,
}

/// One registration that completed a Space invitation.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct SpaceInvitationComplete {
    pub account: HostAccount,
    pub url: String,
}

/// A handoff URL the Space page follows.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
pub struct UrlResponse {
    pub url: String,
}

fn account_json(account: &HostAccount) -> Value {
    json!(account)
}

fn admin_space_json(space: &HostSpace, owner_email: &str) -> AdminSpaceView {
    AdminSpaceView {
        id: space.id,
        address: space.address.clone(),
        name: space.name.clone(),
        owner_email: owner_email.to_owned(),
        status: space.status.clone(),
        created_at: space.created_at,
        deleted_at: space.deleted_at,
    }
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
) -> Result<Json<DeploymentConfig>, HostApiError> {
    let initialized = hosting.initialized().await?;
    let account = if initialized {
        hosting
            .session_from_cookie(&headers)
            .await
            .map(|(account, _)| account)
    } else {
        None
    };
    let default_space_id = hosting.default_space_id().await?;
    let admission = hosting.admission_settings().await?;
    let ux_mode = match hosting.policy.ux_mode {
        crate::config::UxMode::Single => "single",
        crate::config::UxMode::Multi => "multi",
    };
    let address_mode = match &hosting.policy.address_mode {
        crate::config::AddressMode::SingleOrigin { .. } => "single_origin",
        crate::config::AddressMode::Subdomain { .. } => "subdomain",
    };
    // The client hides Hosted Compute billing affordances on a Local
    // deployment; only this deployment fact distinguishes the two.
    let mode = match hosting.proxy.deployment() {
        crate::config::DeploymentMode::Local => "local",
        crate::config::DeploymentMode::Standalone | crate::config::DeploymentMode::Cluster => {
            "hosted"
        }
    };
    let email_delivery = hosting.mailer().is_some();
    Ok(Json(DeploymentConfig {
        initialized,
        ux_mode: ux_mode.to_owned(),
        mode: Some(mode.to_owned()),
        address_mode: address_mode.to_owned(),
        require_email: hosting.policy.security.require_email,
        email_delivery,
        email_otp_enabled: hosting.policy.security.require_email && email_delivery,
        registration_mode: admission.registration_mode,
        default_space_quota: admission.default_space_quota,
        passkey_enabled: passkey_enabled(&hosting.public_origin()),
        default_space_id,
        root_origin: hosting.public_origin(),
        domain: hosting.domain().to_owned(),
        origin: hosting.public_origin(),
        email_verification: hosting.verification_required(),
        account,
    }))
}

fn passkey_enabled(origin: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    crate::passkey::ceremony_origin(&url)
}

async fn setup(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<SetupRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    if request.password.len() < crate::identity::MIN_PASSWORD_BYTES {
        return Err(HostApiError::password_too_short());
    }
    if hosting.single_origin() && hosting.store().has_accounts().await? {
        let identifier = if hosting.policy.security.require_email {
            request.email.as_deref()
        } else {
            request.username.as_deref()
        }
        .ok_or_else(|| {
            HostApiError::invalid(if hosting.policy.security.require_email {
                "enter your email address"
            } else {
                "enter your username"
            })
        })?;
        let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
        let Some(result) = hosting
            .login(
                source,
                identifier,
                &request.password,
                SessionClient::new("browser", ""),
            )
            .await?
        else {
            return Err(HostApiError::unauthorized(
                if hosting.policy.security.require_email {
                    "the email or password is not correct"
                } else {
                    "the username or password is not correct"
                },
            ));
        };
        let (account, token) = match result {
            super::HostLogin::Session { account, token } => (account, token),
            super::HostLogin::Authenticator { challenge } => {
                return Ok(
                    Json(json!({"totp_required": true, "challenge": challenge})).into_response()
                );
            }
        };
        hosting.ensure_default_space(&account).await?;
        let mut response = Json(account_json(&account)).into_response();
        set_cookie(&mut response, hosting.session_cookie(&token));
        return Ok(response);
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
        .ok_or_else(|| {
            HostApiError::invalid(if hosting.policy.security.require_email {
                "enter your email address"
            } else {
                "enter your username"
            })
        })?;
    let Some(result) = hosting
        .login(source, identifier, &request.password, request.client.into())
        .await?
    else {
        return Err(HostApiError::unauthorized(
            if hosting.policy.security.require_email {
                "the email or password is not correct"
            } else {
                "the username or password is not correct"
            },
        ));
    };
    let (account, token) = match result {
        super::HostLogin::Session { account, token } => (account, token),
        super::HostLogin::Authenticator { challenge } => {
            return Ok(Json(json!({"totp_required": true, "challenge": challenge})).into_response());
        }
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&token));
    Ok(response)
}

async fn login_totp(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<AuthenticatorLogin>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let Some((account, token)) = hosting
        .finish_authenticator_login(source, &request.challenge, &request.code)
        .await?
    else {
        return Err(HostApiError::unauthorized("the sign-in was refused"));
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&token));
    Ok(response)
}

async fn list_passkeys(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<Vec<crate::passkey::PasskeyView>>, HostApiError> {
    let passkeys = hosting
        .list_passkeys(authed.account.id, authed.session.id)
        .await?;
    Ok(Json(passkeys))
}

async fn start_passkey_registration(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::CreationChallengeResponse>>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (challenge, options) = hosting
        .start_passkey_registration(&authed.account, &authed.session)
        .await?;
    Ok(Json(PasskeyOptions { challenge, options }))
}

async fn finish_passkey_registration(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<PasskeyRegisterFinish>,
) -> Result<Json<crate::passkey::PasskeyView>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let passkey = hosting
        .finish_passkey_registration(
            &authed.account,
            &authed.session,
            &request.challenge,
            &request.credential,
            request.name.as_deref(),
        )
        .await?;
    Ok(Json(passkey))
}

async fn start_passkey_login(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginStart>,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::RequestChallengeResponse>>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .start_passkey_login(source, &request.identifier)
        .await?
        .map(|(challenge, options)| Json(PasskeyOptions { challenge, options }))
        .ok_or_else(|| HostApiError::unauthorized("the sign-in was refused"))
}

async fn finish_passkey_login(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginFinish>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let Some((account, token)) = hosting
        .finish_passkey_login(source, &request.challenge, &request.credential)
        .await?
    else {
        return Err(HostApiError::unauthorized("the sign-in was refused"));
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&token));
    Ok(response)
}

async fn rename_passkey(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<PasskeyRename>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    let credential_id = URL_SAFE_NO_PAD
        .decode(id)
        .map_err(|_| HostApiError::not_found("no such passkey"))?;
    hosting
        .rename_passkey(
            authed.account.id,
            authed.session.id,
            &credential_id,
            Some(&request.name),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_passkey(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let credential_id = URL_SAFE_NO_PAD
        .decode(id)
        .map_err(|_| HostApiError::not_found("no such passkey"))?;
    committed_no_content(
        hosting
            .remove_passkey(authed.account.id, &credential_id)
            .await,
    )
}

async fn start_authenticator(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<AuthenticatorSetup>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let started = hosting.start_authenticator(&authed.account).await?;
    Ok(Json(AuthenticatorSetup {
        uri: started.uri,
        secret: started.secret,
        algorithm: "SHA1".to_owned(),
        digits: 6,
        period: 30,
    }))
}

async fn confirm_authenticator(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AuthenticatorCode>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    hosting
        .confirm_authenticator(authed.account.id, &request.code)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_authenticator(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AuthenticatorCode>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    hosting
        .remove_authenticator(authed.account.id, &request.code)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn reset_authenticator(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let account = hosting
        .require_fresh_operator(
            &authed.account,
            "only an Operator can reset an Authenticator",
        )
        .await?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    hosting.reset_authenticator(&account, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn start_device_login(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<DeviceLoginStart>,
) -> Result<Json<Value>, HostApiError> {
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let client = request.client.trim();
    if client.is_empty() || client.len() > 256 || client.chars().any(char::is_control) {
        return Err(HostApiError::invalid(
            "the client name is at most 256 bytes and has no control characters",
        ));
    }
    let token_hash = pairing_hash(&request.token_hash)
        .ok_or_else(|| HostApiError::invalid("token_hash must be a base64url SHA-256 digest"))?;
    let poll_hash = pairing_hash(&request.poll_hash)
        .ok_or_else(|| HostApiError::invalid("poll_hash must be a base64url SHA-256 digest"))?;
    let token_hash: [u8; 32] = token_hash
        .try_into()
        .map_err(|_| HostApiError::invalid("token_hash must be a base64url SHA-256 digest"))?;
    let poll_hash: [u8; 32] = poll_hash
        .try_into()
        .map_err(|_| HostApiError::invalid("poll_hash must be a base64url SHA-256 digest"))?;
    let started = hosting
        .start_device_login(source, client, &token_hash, &poll_hash)
        .await?;
    Ok(Json(json!({
        "device": started.device,
        "code": started.code,
        "expires_in": crate::identity::PAIRING_TTL_SECS,
        "interval": crate::identity::PAIRING_POLL_SECS,
        "verification_url": format!(
            "{}/device?code={}",
            hosting.public_origin(),
            crate::identity::display_code(&started.code)
        ),
    })))
}

async fn poll_device_login(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    AxumPath(device): AxumPath<String>,
    Json(request): Json<DeviceLoginPoll>,
) -> Result<Json<DeviceLoginReply>, HostApiError> {
    if !pairing_device(&device) || !pairing_secret(&request.secret) {
        return Err(HostApiError::not_found("no such device login"));
    }
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    match hosting
        .poll_device_login(source, &device, &request.secret)
        .await?
    {
        Some(super::DeviceLoginState::Pending) => Ok(Json(DeviceLoginReply::Pending)),
        Some(super::DeviceLoginState::Approved { account }) => {
            Ok(Json(DeviceLoginReply::Approved {
                account: account_json(&account),
            }))
        }
        Some(super::DeviceLoginState::Denied) => Ok(Json(DeviceLoginReply::Denied)),
        None => Err(HostApiError::not_found("no such device login")),
    }
}

async fn preview_device_login(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let preview = hosting
        .preview_device_login(authed.account.id, &request.code)
        .await?;
    Ok(Json(
        json!({"client": preview.client, "expires_in": preview.expires_in}),
    ))
}

async fn approve_device_login(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<Json<DeviceApprovalResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let approval = hosting
        .approve_device_login(authed.account.id, &request.code)
        .await?;
    Ok(Json(DeviceApprovalResponse {
        account: approval.account,
        already_bound: approval.already_bound,
    }))
}

async fn deny_device_login(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    hosting
        .deny_device_login(authed.account.id, &request.code)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Decodes one base64url SHA-256 digest sent by a CLI.
fn pairing_hash(value: &str) -> Option<Vec<u8>> {
    if !pairing_secret(value) {
        return None;
    }
    URL_SAFE_NO_PAD.decode(value).ok()
}

/// Returns whether a value is a 32-byte URL-safe base64 secret.
fn pairing_secret(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Returns whether a value has the shape of an issued device identifier.
fn pairing_device(value: &str) -> bool {
    value.len() == 22
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 16)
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
) -> Result<Json<Vec<SessionView>>, HostApiError> {
    let sessions = hosting.store().sessions_for(authed.account.id).await?;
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

async fn me(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<HostMe>, HostApiError> {
    let has_authenticator = hosting.has_authenticator(authed.account.id).await?;
    let has_password = hosting.has_password(authed.account.id).await?;
    Ok(Json(HostMe {
        account: authed.account,
        has_authenticator,
        has_password,
    }))
}

async fn request_email_otp(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<RequestEmailOtpRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting.request_email_otp(source, &request.email).await?;
    Ok(Json(json!({ "sent": true })))
}

async fn verify_email_otp(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<VerifyEmailOtpRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    match hosting
        .verify_email_otp(
            source,
            &request.email,
            &request.code,
            request.display_name.as_deref(),
            request.client.into(),
        )
        .await?
    {
        EmailOtpOutcome::Session {
            account,
            token,
            created,
            space_url,
        } => {
            let mut body = account_json(&account);
            body["created"] = json!(created);
            if let Some(url) = space_url {
                body["url"] = json!(url);
            }
            let mut response = Json(body).into_response();
            set_cookie(&mut response, hosting.session_cookie(&token));
            Ok(response)
        }
        EmailOtpOutcome::Authenticator { challenge } => Ok(Json(json!({
            "totp_required": true,
            "challenge": challenge,
        }))
        .into_response()),
    }
}

async fn register_open(
    State(hosting): State<Arc<Hosting>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<OpenRegisterRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let registered = hosting
        .register_open(
            source,
            request.email.as_deref(),
            request.username.as_deref(),
            request.display_name.as_deref(),
            &request.password,
            request.code.as_deref(),
            request.client.into(),
        )
        .await?;
    let mut body = account_json(&registered.account);
    if let Some(url) = registered.space_url {
        body["url"] = json!(url);
    }
    let mut response = (StatusCode::CREATED, Json(body)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&registered.token));
    Ok(response)
}

async fn admin_get_admission(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<super::AdmissionSettings>, HostApiError> {
    hosting
        .require_fresh_operator(
            &authed.account,
            "only an Operator can view admission settings",
        )
        .await?;
    let settings = hosting.admission_settings().await?;
    Ok(Json(settings))
}

async fn admin_update_admission(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AdminAdmissionPatch>,
) -> Result<Json<super::AdmissionSettings>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let settings = hosting
        .update_admission_settings(
            &authed.account,
            request.registration_mode,
            request.default_space_quota,
        )
        .await?;
    Ok(Json(settings))
}

async fn admin_accounts(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<AdminAccountsResponse>, HostApiError> {
    let accounts = hosting.admin_accounts(&authed.account).await?;
    let confirmed: HashSet<Id> = hosting
        .store()
        .confirmed_authenticators()
        .await?
        .into_iter()
        .collect();
    let accounts = accounts
        .iter()
        .map(|account| AdminAccountView {
            account: account.clone(),
            has_authenticator: confirmed.contains(&account.id),
        })
        .collect();
    Ok(Json(AdminAccountsResponse { accounts }))
}

async fn set_account_disabled(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetDisabledRequest>,
) -> Result<Json<AdminAccountView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let account = hosting
        .set_account_disabled(&authed.account, id, request.disabled)
        .await?;
    let has_authenticator = hosting.has_authenticator(account.id).await?;
    Ok(Json(AdminAccountView {
        account,
        has_authenticator,
    }))
}

async fn admin_spaces(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<AdminSpacesResponse>, HostApiError> {
    let spaces = hosting.admin_spaces(&authed.account).await?;
    let spaces = spaces
        .iter()
        .map(|(space, owner_email)| admin_space_json(space, owner_email))
        .collect();
    Ok(Json(AdminSpacesResponse { spaces }))
}

async fn set_space_disabled(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetDisabledRequest>,
) -> Result<Json<AdminSpaceView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    hosting.reject_single_origin_mutation()?;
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

#[derive(Deserialize)]
struct CreditAdjustRequest {
    #[serde(default)]
    amount_micro_usd: Option<u64>,
    #[serde(default)]
    amount_usd: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

impl CreditAdjustRequest {
    fn resolve_micro_usd(&self) -> Result<u64, HostApiError> {
        if let Some(micro) = self.amount_micro_usd {
            return Ok(micro);
        }
        if let Some(usd) = self.amount_usd.as_deref() {
            return neha::usage::parse_usd_to_micro_usd(usd)
                .map_err(|error| HostApiError::invalid(error.to_string()));
        }
        Err(HostApiError::invalid(
            "provide amount_micro_usd or amount_usd",
        ))
    }
}

#[derive(Deserialize)]
struct SetCreditSuspendedRequest {
    suspended: bool,
}

#[derive(Deserialize)]
struct AdminUsageQuery {
    #[serde(default)]
    period: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
}

async fn admin_billing_catalog(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<AdminCatalogResponse>, HostApiError> {
    let vendors = hosting.admin_list_catalog_vendors(&authed.account).await?;
    Ok(Json(AdminCatalogResponse { vendors }))
}

async fn admin_list_deployment_providers(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<AdminProvidersResponse>, HostApiError> {
    let (config, providers) = hosting
        .admin_list_deployment_providers(&authed.account)
        .await?;
    Ok(Json(AdminProvidersResponse { config, providers }))
}

async fn admin_add_deployment_provider(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<super::AdminAddProviderRequest>,
) -> Result<Json<AdminProviderCreatedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let (provider, models) = hosting
        .admin_add_deployment_provider(&authed.account, request)
        .await?;
    Ok(Json(AdminProviderCreatedResponse { provider, models }))
}

async fn admin_preview_deployment_provider_models(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<super::AdminPreviewProviderRequest>,
) -> Result<Json<AdminPreviewModelsResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let models = hosting
        .admin_preview_deployment_models(&authed.account, request)
        .await?;
    Ok(Json(AdminPreviewModelsResponse { models }))
}

async fn admin_delete_deployment_provider(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let removed = hosting
        .admin_delete_deployment_provider(&authed.account, id)
        .await?;
    if !removed {
        return Err(HostApiError::not_found("no such Deployment Provider"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn admin_list_deployment_models(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<AdminModelsResponse>, HostApiError> {
    let (config, models) = hosting
        .admin_list_deployment_models(&authed.account)
        .await?;
    Ok(Json(AdminModelsResponse { config, models }))
}

async fn admin_update_deployment_model(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(patch): Json<super::AdminUpdateModelRequest>,
) -> Result<Json<AdminModelUpdatedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Model"))?;
    let model = hosting
        .admin_update_deployment_model(&authed.account, id, patch)
        .await?;
    Ok(Json(AdminModelUpdatedResponse { model }))
}

async fn admin_update_billing_config(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(patch): Json<super::AdminBillingConfigPatch>,
) -> Result<Json<BillingConfigResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let config = hosting
        .admin_update_billing_config(&authed.account, patch)
        .await?;
    Ok(Json(BillingConfigResponse { config }))
}

async fn admin_list_space_credits(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<AdminCreditsOverview>, HostApiError> {
    let overview = hosting.admin_list_space_credits(&authed.account).await?;
    Ok(Json(overview))
}

async fn admin_space_credit_detail(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AdminSpaceCreditDetail>, HostApiError> {
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let detail = hosting
        .admin_space_credit_detail(&authed.account, id)
        .await?;
    Ok(Json(detail))
}

async fn admin_grant_space_credit(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<CreditAdjustRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let amount = request.resolve_micro_usd()?;
    let credit = hosting
        .admin_grant_space_credit(&authed.account, id, amount, request.note.as_deref())
        .await?;
    Ok(Json(json!({"credit": credit})))
}

async fn admin_revoke_space_credit(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<CreditAdjustRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let amount = request.resolve_micro_usd()?;
    let credit = hosting
        .admin_revoke_space_credit(&authed.account, id, amount, request.note.as_deref())
        .await?;
    Ok(Json(json!({"credit": credit})))
}

async fn admin_set_space_credit_suspended(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetCreditSuspendedRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let credit = hosting
        .admin_set_space_credit_suspended(&authed.account, id, request.suspended)
        .await?;
    Ok(Json(json!({"credit": credit})))
}

async fn admin_deployment_usage(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
    Query(query): Query<AdminUsageQuery>,
) -> Result<Json<Value>, HostApiError> {
    let period = match query.period.as_deref() {
        None | Some("") | Some("month") => neha::surface::UsagePeriod::Month,
        Some("today") => neha::surface::UsagePeriod::Today,
        Some("7d") | Some("days_7") | Some("last_7d") => neha::surface::UsagePeriod::Days7,
        Some("30d") | Some("days_30") | Some("last_30d") => neha::surface::UsagePeriod::Days30,
        Some("all") => neha::surface::UsagePeriod::All,
        Some(other) => {
            return Err(HostApiError::invalid(format!(
                "unknown usage period {other:?}; use today, 7d, month, 30d, or all"
            )));
        }
    };
    let space_filter = match query.space_id.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            raw.parse::<Id>()
                .map_err(|_| HostApiError::invalid("invalid space_id"))?,
        ),
        None => None,
    };
    let kind = match query.kind.as_deref().filter(|kind| !kind.is_empty()) {
        None => neha::usage::UsageKindFilter::All,
        Some(raw) => neha::usage::UsageKindFilter::parse(raw).ok_or_else(|| {
            HostApiError::invalid("unknown usage kind; use all, model, or compute")
        })?,
    };
    let summary = hosting
        .admin_deployment_usage(&authed.account, period, space_filter, kind)
        .await?;
    Ok(Json(json!(summary)))
}

async fn list_invitations(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<InvitationsResponse>, HostApiError> {
    let invitations = hosting.list_invitations(&authed.account).await?;
    Ok(Json(InvitationsResponse { invitations }))
}

async fn create_invitation(
    State(hosting): State<Arc<Hosting>>,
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

async fn revoke_invitation(
    State(hosting): State<Arc<Hosting>>,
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
) -> Result<Json<AcceptInvitationResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (account, consumed) = hosting
        .accept_invitation(&authed.account, &request.token)
        .await?;
    Ok(Json(AcceptInvitationResponse { account, consumed }))
}

async fn spaces(
    State(hosting): State<Arc<Hosting>>,
    authed: HostAuthed,
) -> Result<Json<SpacesResponse>, HostApiError> {
    let mut spaces = hosting
        .store()
        .spaces_for_account(authed.account.id)
        .await?;
    hosting.sync_spaces_batch(&mut spaces).await?;
    let mut views = Vec::with_capacity(spaces.len());
    for space in spaces {
        let role = hosting
            .store()
            .space_role(space.id, authed.account.id)
            .await?;
        views.push(SpaceView {
            url: hosting.space_origin(&space.address),
            role,
            space,
        });
    }
    Ok(Json(SpacesResponse { spaces: views }))
}

async fn create_space(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<CreateSpaceRequest>,
) -> Result<Json<CreatedSpaceResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let space = hosting
        .create_space(&authed.account, &request.name, request.address.as_deref())
        .await?;
    Ok(Json(CreatedSpaceResponse { space }))
}

async fn rename_space(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<RenameSpaceRequest>,
) -> Result<Json<Value>, HostApiError> {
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
) -> Result<Json<UrlResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let url = hosting
        .enter_space(&authed.account, &authed.session, id)
        .await?;
    Ok(Json(UrlResponse { url }))
}

async fn leave_impact(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<crate::commands::plane::DepartureImpact>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let impact = hosting.leave_impact(&authed.account, id).await?;
    Ok(Json(impact))
}

async fn remove_impact(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, account_id)): AxumPath<(String, String)>,
) -> Result<Json<crate::commands::plane::DepartureImpact>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let target: Id = account_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Member"))?;
    let impact = hosting.remove_impact(&authed.account, id, target).await?;
    Ok(Json(impact))
}

async fn leave(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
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
) -> Result<Json<HostSpaceMembersResponse>, HostApiError> {
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let members = hosting.space_members(&authed.account, id).await?;
    let members = members
        .into_iter()
        .map(|member| HostSpaceMemberView {
            account_id: member.account_id,
            email: member.email,
            username: member.username,
            display_name: member.display_name,
            role: member.role,
            joined_at: member.joined_at,
            has_authenticator: member.has_authenticator,
        })
        .collect();
    Ok(Json(HostSpaceMembersResponse { members }))
}

async fn remove_space_member(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, account_id)): AxumPath<(String, String)>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let account_id: Id = account_id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Member"))?;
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
) -> Result<Json<CreatedSpaceInvitation>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let (label, max_uses) = if body.is_empty() {
        (None, DEFAULT_SPACE_INVITATION_MAX_USES)
    } else {
        let parsed = serde_json::from_slice::<CreateSpaceInvitationRequest>(&body)
            .map_err(|_| HostApiError::invalid("invalid JSON body"))?;
        (
            parsed.label,
            parsed.max_uses.unwrap_or(DEFAULT_SPACE_INVITATION_MAX_USES),
        )
    };
    let (url, invitation) = hosting
        .create_space_invitation(&authed.account, id, label.as_deref(), max_uses)
        .await?;
    Ok(Json(CreatedSpaceInvitation { url, invitation }))
}

async fn list_space_invitations(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<SpaceInvitationsResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    hosting.sync_space_id(id).await?;
    let invitations = hosting.list_space_invitations(&authed.account, id).await?;
    Ok(Json(SpaceInvitationsResponse { invitations }))
}

async fn revoke_space_invitation(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath((id, invitation_id)): AxumPath<(String, String)>,
) -> Result<Response, HostApiError> {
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
        SpaceInvitationRegistration::Pending {
            account,
            session_token,
        } => {
            let mut response = (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "code": "member_provision_pending",
                    "message": "the Space Owner is not ready; retry joining with the same Space name",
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

async fn static_file(
    State(hosting): State<Arc<Hosting>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    let Some(configured) = hosting.ui() else {
        return HostApiError::not_found("no browser client is configured").into_response();
    };
    let Ok(root) = tokio::fs::canonicalize(configured).await else {
        return HostApiError::not_found("the browser client is missing").into_response();
    };
    let requested = uri.path().trim_start_matches('/');
    let single_origin = hosting.single_origin();
    let requested = if requested.is_empty()
        || matches!(
            requested,
            "setup" | "login" | "invite" | "space-invite" | "admin" | "device" | "reset"
        ) {
        PathBuf::from(if single_origin {
            "index.html"
        } else {
            "host.html"
        })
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
        _ => match tokio::fs::canonicalize(root.join(if single_origin {
            "index.html"
        } else {
            "host.html"
        }))
        .await
        {
            Ok(index) if index.starts_with(&root) && index.is_file() => index,
            _ => return HostApiError::not_found("the browser client is missing").into_response(),
        },
    };
    let Ok(bytes) = tokio::fs::read(&target).await else {
        return HostApiError::not_found("no such file").into_response();
    };
    let content_type = content_type(&target);
    let cache = if single_origin {
        crate::server::client_cache_control(&root, &target)
    } else {
        if target
            .strip_prefix(&root)
            .is_ok_and(|relative| relative.starts_with("assets"))
        {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        }
    };
    let mut response = ([(CONTENT_TYPE, content_type)], bytes).into_response();
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static(cache));
    if single_origin {
        let host = headers
            .get(axum::http::header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or(&hosting.config.domain);
        crate::server::add_space_security_headers(
            &mut response,
            Some(&hosting.config.origin),
            host,
        );
        return response;
    }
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

#[cfg(test)]
mod wire_tests {
    //! Wire-shape guards for the Control Plane DTOs `neha-wire` exports.
    //!
    //! Each DTO replaced a hand-built `json!` body, so the test states the
    //! JSON the client already reads and checks that serialization still
    //! matches it byte for byte after a decode.

    use super::*;
    use crate::server::{
        SpaceDirectoryInvitation, SpaceDirectoryInvitationCreated, SpaceDirectoryMember,
    };
    use neha::seq::Seq;
    use serde::Serialize;
    use serde::de::DeserializeOwned;

    fn id(tag: &[u8]) -> Id {
        Id::from_deterministic(0, &[tag])
    }

    fn round_trip<T>(value: &T) -> serde_json::Value
    where
        T: Serialize + DeserializeOwned,
    {
        let encoded = serde_json::to_value(value).expect("the DTO serializes");
        let decoded: T = serde_json::from_value(encoded.clone()).expect("the DTO decodes");
        let again = serde_json::to_value(decoded).expect("the decoded DTO serializes");
        assert_eq!(again, encoded, "the round trip preserves the wire shape");
        encoded
    }

    fn account() -> HostAccount {
        HostAccount {
            id: id(b"account"),
            email: Some("ada@example.test".to_owned()),
            username: None,
            email_verified: true,
            display_name: "Ada".to_owned(),
            is_operator: true,
            space_quota: 2,
            status: "active".to_owned(),
            created_at: 41,
        }
    }

    fn space() -> HostSpace {
        HostSpace {
            id: id(b"space"),
            address: "alpha".to_owned(),
            name: "Alpha".to_owned(),
            owner_account_id: id(b"account"),
            status: "active".to_owned(),
            created_at: 42,
            deleted_at: None,
            directory_synced_seq: Some(Seq::from_i64(7).expect("a positive seq")),
        }
    }

    #[test]
    fn deployment_config_keeps_its_public_shape() {
        let config = DeploymentConfig {
            initialized: true,
            ux_mode: "multi".to_owned(),
            address_mode: "subdomain".to_owned(),
            mode: Some("hosted".to_owned()),
            require_email: true,
            email_delivery: false,
            email_otp_enabled: false,
            registration_mode: crate::config::RegistrationMode::InviteOnly,
            default_space_quota: 3,
            passkey_enabled: true,
            default_space_id: Some(id(b"space")),
            root_origin: "https://neha.test".to_owned(),
            domain: "neha.test".to_owned(),
            origin: "https://neha.test".to_owned(),
            email_verification: false,
            account: Some(account()),
        };
        let value = round_trip(&config);
        assert_eq!(value["ux_mode"], json!("multi"));
        assert_eq!(value["address_mode"], json!("subdomain"));
        assert_eq!(value["registration_mode"], json!("invite_only"));
        assert_eq!(value["account"]["display_name"], json!("Ada"));
        assert_eq!(value["default_space_id"], json!(id(b"space")));
    }

    #[test]
    fn host_me_flattens_the_account_onto_the_body() {
        let value = round_trip(&HostMe {
            account: account(),
            has_authenticator: true,
            has_password: false,
        });
        assert_eq!(value["id"], json!(id(b"account")));
        assert_eq!(value["status"], json!("active"));
        assert_eq!(value["has_authenticator"], json!(true));
        assert_eq!(value["has_password"], json!(false));
        assert!(value.get("account").is_none());
    }

    #[test]
    fn space_view_flattens_its_directory_row() {
        let value = round_trip(&SpaceView {
            space: space(),
            role: Some("owner".to_owned()),
            url: "https://alpha.neha.test".to_owned(),
        });
        assert_eq!(value["id"], json!(id(b"space")));
        assert_eq!(value["owner_account_id"], json!(id(b"account")));
        assert_eq!(value["role"], json!("owner"));
        assert_eq!(value["url"], json!("https://alpha.neha.test"));
        assert!(value.get("directory_synced_seq").is_none());
    }

    #[test]
    fn admin_views_keep_the_operator_side_shapes() {
        let account = round_trip(&AdminAccountView {
            account: account(),
            has_authenticator: true,
        });
        assert_eq!(account["has_authenticator"], json!(true));
        assert_eq!(account["is_operator"], json!(true));
        assert!(account.get("account").is_none());

        let space = round_trip(&AdminSpaceView {
            id: id(b"space"),
            address: "alpha".to_owned(),
            name: "Alpha".to_owned(),
            owner_email: "ada@example.test".to_owned(),
            status: "active".to_owned(),
            created_at: 42,
            deleted_at: Some(43),
        });
        assert_eq!(space["owner_email"], json!("ada@example.test"));
        assert_eq!(space["deleted_at"], json!(43));
        assert!(space.get("owner_account_id").is_none());
    }

    #[test]
    fn session_view_keeps_its_camel_case_wire_names() {
        let value = round_trip(&SessionView {
            id: id(b"session"),
            kind: "browser".to_owned(),
            name: "Firefox".to_owned(),
            created_at: 51,
            last_seen: 52,
            current: true,
        });
        assert_eq!(value["createdAt"], json!(51));
        assert_eq!(value["lastSeen"], json!(52));
        assert!(value.get("created_at").is_none());
    }

    #[test]
    fn host_space_members_response_keeps_its_wire_shape() {
        let value = round_trip(&HostSpaceMembersResponse {
            members: vec![HostSpaceMemberView {
                account_id: id(b"account"),
                email: Some("ada@example.test".to_owned()),
                username: None,
                display_name: "Ada".to_owned(),
                role: "owner".to_owned(),
                joined_at: 81,
                has_authenticator: true,
            }],
        });
        assert_eq!(value["members"][0]["role"], json!("owner"));
        assert_eq!(value["members"][0]["joined_at"], json!(81));
        // `is_operator` is a stored fact, not part of this response.
        assert!(value["members"][0].get("is_operator").is_none());
    }

    #[test]
    fn directory_views_keep_their_wire_shapes() {
        let member = round_trip(&SpaceDirectoryMember {
            local_user_id: id(b"user"),
            account_id: id(b"account"),
            display_name: "Ada".to_owned(),
            email: Some("ada@example.test".to_owned()),
            username: None,
            role: "owner".to_owned(),
            joined_at: 61,
            is_owner: true,
            is_operator: false,
            has_authenticator: true,
        });
        assert_eq!(member["role"], json!("owner"));
        assert_eq!(member["has_authenticator"], json!(true));

        let invitation = SpaceDirectoryInvitation {
            id: id(b"invitation"),
            created_at: 62,
            expires_at: 63,
            status: "pending".to_owned(),
            label: Some("Ada".to_owned()),
            max_uses: 2,
            use_count: 0,
        };
        let value = round_trip(&invitation);
        assert_eq!(value["max_uses"], json!(2));
        assert_eq!(value["use_count"], json!(0));

        let created = round_trip(&SpaceDirectoryInvitationCreated {
            url: Some("https://neha.test/space-invite#secret".to_owned()),
            invitation,
        });
        assert_eq!(created["invitation"]["id"], json!(id(b"invitation")));
    }

    #[test]
    fn created_invitation_keeps_the_operator_payload() {
        let value = round_trip(&CreatedInvitation {
            url: "https://neha.test/invite#secret".to_owned(),
            invitation: HostInvitation {
                id: id(b"invitation"),
                quota: 2,
                created_by: id(b"operator"),
                created_at: 71,
                expires_at: 72,
                used_at: None,
                used_by: None,
                expires: false,
            },
        });
        assert_eq!(value["invitation"]["quota"], json!(2));
        assert_eq!(value["invitation"]["created_by"], json!(id(b"operator")));
        assert!(value["invitation"].get("used_at").is_some());
    }

    #[test]
    fn departure_impact_round_trips() {
        let value = round_trip(&crate::commands::plane::DepartureImpact {
            owned_bots: 1,
            shared_bots: 2,
            affected_other_standing_work: 3,
            shared_pages_to_archive: 4,
            private_pages_deleted: 5,
            groups_needing_successor: 6,
        });
        assert_eq!(value["groups_needing_successor"], json!(6));
    }
}
