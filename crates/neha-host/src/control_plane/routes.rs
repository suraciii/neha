//! The root domain: sign-in, Passkeys, Authenticators, Sessions, Account
//! invitations, Deployment administration, and the files that render them.
//!
//! Space-lifecycle endpoints live in the sibling `space_routes` module.

use std::collections::HashSet;

use std::sync::Arc;

use axum::Router;
use axum::extract::{ConnectInfo, FromRequestParts, OriginalUri, Path as AxumPath, Query, State};
use axum::http::header::{CONTENT_TYPE, ORIGIN, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, delete, get, patch, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_host_api::{
    AdminMcpOAuthClientInput, AdminMcpOAuthClientView, AdminPluginSettings, AdminPluginSettingsView,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;

use neha::seam::SessionClient;

use super::mail::{MailLocale, MailTestError};
use super::{
    AdminCreditAdjustmentResponse, AdminCreditsOverview, AdminSpaceCreditDetail, ControlPlane,
    EmailChangeOutcome, EmailOtpOutcome, ExternalCallback, ExternalStart, ExternalStep,
    HostAccount, HostOrigin, HostOriginKind, HostSession, HostSpace, HostingError,
    SpaceInvitationRegistration,
};

/// The public 503 message when an Account freeze left Space Runs unstopped.
pub const FREEZE_INCOMPLETE_MESSAGE: &str = "the Account is disabled, but its Spaces could not cancel their Runs; retry the disable request";

/// The public 503 message when a disabled Space could not be unfrozen.
pub const UNFREEZE_INCOMPLETE_MESSAGE: &str = "the Space could not be unfrozen; retry later";

pub fn router(hosting: Arc<ControlPlane>) -> Router {
    let router = Router::new()
        .route("/healthz", get(health))
        .route("/readyz", get(ready))
        .route("/api/host/config", get(config))
        .route("/api/host/login", post(login))
        .route("/api/host/login/totp", post(login_totp))
        .route("/api/host/login/code/request", post(request_email_otp))
        .route("/api/host/login/code/verify", post(verify_email_otp))
        .route("/api/host/register", post(register_open))
        .route(
            "/api/host/oauth/{provider}/start",
            get(start_external_sign_in).post(start_external_sign_in_json),
        )
        .route(
            "/api/host/oauth/{provider}/callback",
            get(external_sign_in_callback),
        )
        .route("/api/host/identities", get(list_identities))
        .route("/api/host/identities/{id}", delete(remove_linked_identity))
        .route("/api/host/oauth/{provider}/link", post(start_identity_link))
        .route(
            "/api/host/identities/link/complete",
            post(complete_identity_link),
        )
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
        .route("/api/host/connect/pair", post(create_connect_pair))
        .route("/api/host/direct/pair", post(create_direct_pair))
        .route("/api/host/direct/pair/{pair_id}", get(direct_pair_state))
        .route("/api/host/connect/pair/{nonce}", get(connect_pair_state))
        .route("/api/host/connect/start", post(start_browser_connect))
        .route(
            "/api/host/connect/{device}/poll",
            post(poll_browser_connect),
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
        .route("/api/host/email/change/request", post(request_email_change))
        .route("/api/host/email/change/confirm", post(confirm_email_change))
        .route("/api/host/logout", post(logout))
        .route("/api/host/sessions", get(list_sessions))
        .route(
            "/api/host/sessions/revoke-others",
            post(revoke_other_sessions),
        )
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
        .route(
            "/api/host/space-invitations/received",
            get(received_space_invitations),
        )
        .route(
            "/api/host/space-invitations/received/{id}/accept",
            post(accept_received_space_invitation),
        )
        .route(
            "/api/host/space-invitations/received/{id}/decline",
            post(decline_received_space_invitation),
        )
        .route(
            "/api/host/space-invitations/desktop-handoff",
            post(create_desktop_handoff),
        )
        .route(
            "/api/host/space-invitations/desktop-redeem",
            post(redeem_desktop_handoff),
        )
        .route("/api/host/admin/accounts", get(admin_accounts))
        .route("/api/host/admin/accounts/{id}", patch(update_account))
        .route("/api/host/admin/spaces", get(admin_spaces))
        .route(
            "/api/host/admin/admission",
            get(admin_get_admission).patch(admin_update_admission),
        )
        .route("/api/host/admin/mail/test", post(admin_test_mail))
        .route("/api/host/admin/system", get(admin_system))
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
            patch(admin_update_deployment_provider).delete(admin_delete_deployment_provider),
        )
        .route(
            "/api/host/admin/providers/{id}/test",
            post(admin_test_deployment_provider),
        )
        .route("/api/host/admin/models", get(admin_list_deployment_models))
        .route(
            "/api/host/admin/models/{id}",
            patch(admin_update_deployment_model),
        )
        .route(
            "/api/host/admin/billing/config",
            get(admin_get_billing_config).patch(admin_update_billing_config),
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
        .route(
            "/api/host/admin/plugins",
            get(admin_get_plugin_settings).patch(admin_update_plugin_settings),
        )
        .route(
            "/api/host/admin/plugins/reset",
            post(admin_reset_plugin_settings),
        )
        .route(
            "/api/host/admin/oauth-clients",
            get(admin_list_oauth_clients).post(admin_add_oauth_client),
        )
        .route(
            "/api/host/admin/oauth-clients/reset",
            post(admin_reset_oauth_clients),
        )
        .route(
            "/api/host/admin/oauth-clients/{id}",
            patch(admin_update_oauth_client).delete(admin_delete_oauth_client),
        )
        .route("/api", any(api_not_found))
        .route("/api/", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found));
    let router = if hosting.single_origin() {
        router.route("/metrics", get(hosting_metrics))
    } else {
        router
    };
    router.with_state(hosting)
}

/// Liveness stays `ok` while draining: the process is still running.
async fn health() -> &'static str {
    "ok"
}

/// Readiness answers `503` from the first stop request on, so the Service
/// removes this Pod before its Spaces release their leases.
async fn ready(State(hosting): State<Arc<ControlPlane>>) -> Response {
    if hosting.is_shutting_down() {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    } else {
        "ok".into_response()
    }
}

async fn hosting_metrics(headers: HeaderMap) -> Response {
    let Some(expected) = neha_telemetry::metrics::token() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let supplied = neha_net::credentials::request_credential(&headers)
        .ok()
        .flatten()
        .unwrap_or("");
    let authorized = supplied.len() == expected.len()
        && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()));
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let instruments = neha_telemetry::metrics::install();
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
pub struct HostApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl HostApiError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_argument",
            message: message.into(),
        }
    }

    pub fn password_too_short() -> Self {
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

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: message.into(),
        }
    }

    /// The request is not allowed to perform this action.
    pub fn forbidden(message: impl Into<String>) -> Self {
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

    pub fn not_found(message: impl Into<String>) -> Self {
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

    /// The configured mail gateway refused the message.
    fn bad_gateway(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            code: "email_failed",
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

#[cfg(any(test, feature = "test-support"))]
impl HostApiError {
    /// Returns the status and JSON body a test helper reproduces.
    pub fn into_test_body(self) -> (StatusCode, Value) {
        (
            self.status,
            serde_json::json!({"code": self.code, "message": self.message}),
        )
    }
}

impl From<HostingError> for HostApiError {
    fn from(error: HostingError) -> Self {
        match error {
            HostingError::Host(super::HostError::EmailTaken) => {
                Self::forbidden("that email is already registered")
            }
            HostingError::EmailTaken => Self {
                status: StatusCode::CONFLICT,
                code: "email_taken",
                message: "that email is already registered".to_owned(),
            },
            HostingError::EmailUnchanged => Self {
                status: StatusCode::BAD_REQUEST,
                code: "email_unchanged",
                message: "that is already your email".to_owned(),
            },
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
            HostingError::Host(super::HostError::InvitationAlreadyPending) => Self {
                status: StatusCode::CONFLICT,
                code: "invitation_already_pending",
                message: super::HostError::InvitationAlreadyPending.to_string(),
            },
            HostingError::Host(super::HostError::InvitationLimitReached)
            | HostingError::InvitationLimitReached => Self {
                status: StatusCode::CONFLICT,
                code: "invitation_limit_reached",
                message: "this Space already has the maximum number of pending direct invitations"
                    .to_owned(),
            },
            HostingError::EmailUnverified => Self {
                status: StatusCode::FORBIDDEN,
                code: "email_unverified",
                message: "verify your email address before opening Space invitations".to_owned(),
            },
            HostingError::Host(super::HostError::RecipientAlreadyMember)
            | HostingError::RecipientAlreadyMember => Self {
                status: StatusCode::CONFLICT,
                code: "already_member",
                message: "that Account is already a Member of this Space".to_owned(),
            },
            HostingError::DirectInvitationsUnavailable => Self {
                status: StatusCode::BAD_REQUEST,
                code: "direct_invitations_unavailable",
                message: "direct invitations are not available on this deployment".to_owned(),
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
            HostingError::InvalidAuthenticatorCode => Self {
                status: StatusCode::BAD_REQUEST,
                code: "invalid_authenticator_code",
                message: "the authenticator code is not correct".to_owned(),
            },
            HostingError::Host(super::HostError::InvalidEmail) => Self::invalid_email(),
            HostingError::Host(super::HostError::OAuthClientUrlTaken) => Self {
                status: StatusCode::CONFLICT,
                code: "oauth_client_url_taken",
                message: super::HostError::OAuthClientUrlTaken.to_string(),
            },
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
            HostingError::FreezeIncomplete(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "freeze_incomplete",
                message: FREEZE_INCOMPLETE_MESSAGE.to_owned(),
            },
            HostingError::UnfreezeIncomplete(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "unfreeze_incomplete",
                message: UNFREEZE_INCOMPLETE_MESSAGE.to_owned(),
            },
            HostingError::Unavailable(_) => Self::internal("the Space could not be opened"),
            HostingError::ComputePoolUnavailable(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "space_creation_unavailable",
                message: "Space creation is temporarily unavailable; retry later".to_owned(),
            },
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
            HostingError::PasswordLoginDisabled => Self {
                status: StatusCode::FORBIDDEN,
                code: "password_login_disabled",
                message: "this deployment signs Users in through an external provider".to_owned(),
            },
            HostingError::ExternalSignInUnavailable | HostingError::ExternalRefused(_) => Self {
                status: StatusCode::FORBIDDEN,
                code: "external_sign_in_refused",
                message: error.to_string(),
            },
            HostingError::Host(super::HostError::IdentityMissing) => {
                Self::not_found("no such linked account")
            }
            HostingError::Host(super::HostError::LastSignInMethod) => Self {
                status: StatusCode::BAD_REQUEST,
                code: "last_sign_in_method",
                message: "that is the only way this Account can sign in".to_owned(),
            },
            HostingError::IdentityTaken => Self {
                status: StatusCode::CONFLICT,
                code: "identity_taken",
                message: "that external account is already linked to another Account".to_owned(),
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
pub struct HostAuthed {
    pub account: HostAccount,
    pub session: HostSession,
}

/// Resolves one root-domain endpoint's state to its Control Plane.
///
/// Both the account and the Space-lifecycle routers share the extractor, so
/// either state type answers the same Host Session question.
pub trait HostState {
    fn control_plane(&self) -> &ControlPlane;
}

impl HostState for ControlPlane {
    fn control_plane(&self) -> &ControlPlane {
        self
    }
}

impl<T: HostState + ?Sized> HostState for Arc<T> {
    fn control_plane(&self) -> &ControlPlane {
        (**self).control_plane()
    }
}

impl<S: HostState + Send + Sync> FromRequestParts<S> for HostAuthed {
    type Rejection = HostApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let hosting = state.control_plane();
        let authenticated = match neha_net::credentials::request_credential(&parts.headers) {
            Ok(Some(token)) => hosting
                .store()
                .authenticate(&super::store::hash_token(token))
                .await
                .ok()
                .flatten(),
            Ok(None) => hosting.session_from_cookie(&parts.headers).await,
            Err(_) => {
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
    registration_mode: Option<crate::RegistrationMode>,
    #[serde(default)]
    default_space_quota: Option<u32>,
}

#[derive(Deserialize)]
struct MailTestRequest {
    to: String,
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
struct RequestEmailChange {
    email: String,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    totp: Option<String>,
}

#[derive(Deserialize)]
struct ConfirmEmailChange {
    email: String,
    code: String,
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
pub struct UpdateAccountRequest {
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default)]
    pub space_quota: Option<u32>,
}

#[derive(Deserialize)]
pub struct SetSpaceDisabledRequest {
    pub disabled: bool,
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

/// The browser's body when it hands an invitation to a Desktop.
#[derive(Deserialize)]
struct CreateDesktopHandoffRequest {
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
struct RedeemDesktopHandoffRequest {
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

async fn verify_invitation(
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

pub use neha_host_api::routes::{
    AcceptInvitationResponse, AcceptReceivedSpaceInvitationRequest, AdminAccountView,
    AdminAccountsResponse, AdminCatalogResponse, AdminModelUpdatedResponse, AdminModelsResponse,
    AdminPreviewModelsResponse, AdminProviderCreatedResponse, AdminProviderUpdatedResponse,
    AdminProvidersResponse, AdminSpaceView, AdminSpacesResponse, AdminSystemView,
    AuthenticatorSetup, BillingConfigResponse, BrowserConnectPolled, BrowserConnectStart,
    BrowserConnectStarted, ConnectPairResponse, ConnectPairState, ConsoleAccountCapability,
    ConsoleAdminCapabilities, ConsoleCapabilities, ConsoleInvitationsCapability, ConsoleSection,
    ConsoleSpacesCapability, CreatedInvitation, CreatedSpaceResponse, DeploymentConfig,
    DeviceApprovalResponse, DirectPairRequest, DirectPairResponse, DirectPairState,
    EmailChangeResponse, ExternalProviderView, HostMe, IdentitiesResponse, InvitationsResponse,
    LinkedIdentityResponse, LinkedIdentityView, MailTestResponse, ReceivedSpaceInvitationAccepted,
    ReceivedSpaceInvitationsResponse, SessionView, SpaceInvitationComplete, SpaceView,
    SpacesResponse, UrlResponse,
};

pub fn account_json(account: &HostAccount) -> Value {
    json!(account)
}

pub fn admin_space_json(space: &HostSpace, owner_email: &str) -> AdminSpaceView {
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

pub fn set_cookie(response: &mut Response, cookie: String) {
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
}

/// Refuses a browser request whose Origin names another site.
pub fn require_admin_origin(
    headers: &HeaderMap,
    hosting: &ControlPlane,
) -> Result<(), HostApiError> {
    let Some(origin) = single_origin(headers)? else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    let Some(resolved) = hosting.request_origin(headers) else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    if origin.trim_end_matches('/') == resolved.origin {
        return Ok(());
    }
    Err(HostApiError::forbidden(
        "the request did not come from this deployment",
    ))
}

pub fn require_origin(headers: &HeaderMap, hosting: &ControlPlane) -> Result<(), HostApiError> {
    let Some(origin) = single_origin(headers)? else {
        return Ok(());
    };
    // The Host decides which origin this request should have come from; a
    // Local Space accepts its loopback origin and its external HTTPS origin,
    // and nothing else.
    let Some(resolved) = hosting.request_origin(headers) else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    if origin.trim_end_matches('/') == resolved.origin {
        return Ok(());
    }
    Err(HostApiError::forbidden(
        "the request did not come from this deployment",
    ))
}

/// Reads the one `Origin` header a request carries, if any.
///
/// A malformed or repeated `Origin` is never treated as absent: failing closed
/// keeps a proxy from smuggling an unreadable value past the check.
fn single_origin(headers: &HeaderMap) -> Result<Option<&str>, HostApiError> {
    let mut origins = headers.get_all(ORIGIN).iter();
    let Some(first) = origins.next() else {
        return Ok(None);
    };
    let Ok(origin) = first.to_str() else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    if origins.next().is_some() {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    }
    Ok(Some(origin))
}

/// Reads the language an Account email should be written in.
fn mail_locale(headers: &HeaderMap) -> MailLocale {
    MailLocale::from_accept_language(
        headers
            .get(axum::http::header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok()),
    )
}

async fn config(
    State(hosting): State<Arc<ControlPlane>>,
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
    let space_name = match default_space_id {
        Some(id) => hosting.store().space(id).await?.map(|space| space.name),
        None => None,
    };
    let admission = hosting.admission_settings().await?;
    let ux_mode = match hosting.policy.ux_mode {
        neha::config::UxMode::Single => neha::deployment::UxMode::Single,
        neha::config::UxMode::Multi => neha::deployment::UxMode::Multi,
    };
    let address_mode = match &hosting.policy.address_mode {
        neha::config::AddressMode::SingleOrigin { .. } => {
            neha::deployment::AddressMode::SingleOrigin
        }
        neha::config::AddressMode::Subdomain { .. } => neha::deployment::AddressMode::Subdomain,
    };
    let deployment_mode = hosting.proxy.deployment();
    let email_delivery = hosting.mailer().is_some();
    // A remote client reads its own origin, never this machine's loopback
    // listener. The loopback client keeps the loopback origin.
    let request_origin = hosting
        .request_origin(&headers)
        .map(|origin| origin.origin)
        .unwrap_or_else(|| hosting.public_origin());
    // The base domain answers for the origin this request reached: an
    // external client must not learn this machine's loopback hostname.
    let domain = reqwest::Url::parse(&request_origin)
        .ok()
        .and_then(|origin| origin.host_str().map(str::to_owned))
        .unwrap_or_else(|| hosting.domain().to_owned());
    let billing = hosting.store().deployment_config().await?;
    let single_origin = hosting.single_origin();
    let direct_invitations = hosting.direct_space_invitations_enabled().await;
    // The invitation badge counts only for a signed-in Account whose received
    // endpoints are open; a gate refusal reads as zero.
    let pending_invitations = match (&account, direct_invitations) {
        (Some(account), true) => hosting.received_space_invitation_count(account).await,
        _ => 0,
    };
    // A Local deployment runs the Console inside the Space view, so it
    // advertises no Console of its own. Every hosted deployment tells the
    // client which sections it may open; administration exists only for an
    // Operator, so an ordinary Account never sees those pages offered.
    let console =
        (hosting.proxy.deployment() != neha::deployment::DeploymentMode::Local).then(|| {
            ConsoleCapabilities {
                default_section: if single_origin {
                    ConsoleSection::Account
                } else {
                    ConsoleSection::Spaces
                },
                spaces: ConsoleSpacesCapability {
                    visible: true,
                    can_create: !single_origin,
                },
                invitations: ConsoleInvitationsCapability {
                    received: direct_invitations,
                    can_join_by_link: !single_origin,
                    pending_count: pending_invitations,
                },
                account: ConsoleAccountCapability {
                    credentials: true,
                    email: hosting.policy.security.require_email,
                    external_identities: !hosting.external_providers().is_empty(),
                    sessions: true,
                    devices: true,
                },
                administration: account
                    .as_ref()
                    .is_some_and(|account| account.is_operator)
                    .then(|| ConsoleAdminCapabilities {
                        accounts: true,
                        admission: true,
                        account_invitations: !single_origin,
                        spaces: !single_origin,
                        models: !single_origin,
                        credits: !single_origin,
                        plugins: true,
                        hosted_compute: hosting.config.worker_config.is_some(),
                        system: true,
                    }),
            }
        });
    Ok(Json(DeploymentConfig {
        initialized,
        ux_mode,
        address_mode,
        require_email: hosting.policy.security.require_email,
        email_delivery,
        email_otp_enabled: hosting.policy.security.require_email && email_delivery,
        direct_invitations: Some(direct_invitations),
        registration_mode: admission.registration_mode,
        default_space_quota: admission.default_space_quota,
        initial_credit_enabled: Some(
            hosting.config.multi_space && billing.default_initial_credit_micro_usd > 0,
        ),
        passkey_enabled: passkey_enabled(&request_origin),
        default_space_id,
        space_name,
        root_origin: request_origin,
        domain,
        external_origin: hosting.external_origin().map(str::to_owned),
        deployment_mode: Some(deployment_mode),
        connect_enabled: Some(hosting.connect_origin().is_some()),
        direct_access: Some(hosting.direct_access_enabled()),
        billing_support_url: hosting.billing_support_url.clone(),
        password_login: hosting.password_login(),
        external_providers: hosting
            .external_providers()
            .iter()
            .map(|provider| ExternalProviderView {
                id: provider.id.clone(),
                kind: match provider.kind {
                    neha::config::ExternalProviderKind::Google => "google",
                    neha::config::ExternalProviderKind::GitHub => "github",
                    neha::config::ExternalProviderKind::Microsoft => "microsoft",
                    neha::config::ExternalProviderKind::Oidc => "oidc",
                }
                .to_owned(),
                display_name: provider.brand_display_name().to_owned(),
            })
            .collect(),
        console,
        account,
    }))
}

fn passkey_enabled(origin: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    crate::passkey::ceremony_origin(&url)
}

/// Refuses a password endpoint on a deployment that signs Users in elsewhere.
fn require_password_login(hosting: &ControlPlane) -> Result<(), HostApiError> {
    if hosting.password_login() {
        return Ok(());
    }
    Err(HostingError::PasswordLoginDisabled.into())
}

#[derive(Deserialize)]
struct ExternalStartQuery {
    #[serde(default)]
    return_to: Option<String>,
}

#[derive(Deserialize)]
struct ExternalCallbackQuery {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// Resolves the origin this request reached, falling back to the deployment's
/// public origin for a request that names no Host.
fn external_origin(hosting: &ControlPlane, headers: &HeaderMap) -> HostOrigin {
    hosting.request_origin(headers).unwrap_or_else(|| {
        let origin = hosting.public_origin().trim_end_matches('/').to_owned();
        let secure = origin.starts_with("https://");
        HostOrigin {
            kind: HostOriginKind::Local,
            origin,
            secure,
            cookie_name: hosting.session_cookie_name(),
        }
    })
}

/// Sends the browser on to the provider, or back to the sign-in page.
async fn start_external_sign_in(
    State(hosting): State<Arc<ControlPlane>>,
    AxumPath(provider): AxumPath<String>,
    Query(query): Query<ExternalStartQuery>,
    headers: HeaderMap,
) -> Result<Response, HostApiError> {
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_start(
            &provider,
            &headers,
            &origin,
            ExternalStart {
                return_to: query.return_to,
                // A GET is the browser's own navigation, and its query reaches
                // every access log on the way. Invitations travel in a body.
                invite: None,
                space_invite: None,
                link_account: None,
                link_session: None,
            },
        )
        .await?;
    Ok(redirect_step(step))
}

/// The body one page sends to start a sign-in that carries an invitation.
#[derive(Deserialize)]
struct ExternalStartRequest {
    #[serde(default)]
    return_to: Option<String>,
    #[serde(default)]
    invite: Option<String>,
    #[serde(default)]
    space_invite: Option<String>,
}

/// Starts one external sign-in from a request body and answers its address.
///
/// An invitation token is a way in, so it never rides in a URL that a reverse
/// proxy, Gateway, or browser history records: the page hands it to this route
/// and follows the provider address it answers. The binding cookie is set here
/// exactly as the redirecting GET does, so the callback still matches the
/// browser that started the trip.
async fn start_external_sign_in_json(
    State(hosting): State<Arc<ControlPlane>>,
    AxumPath(provider): AxumPath<String>,
    headers: HeaderMap,
    Json(request): Json<ExternalStartRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_start(
            &provider,
            &headers,
            &origin,
            ExternalStart {
                return_to: request.return_to,
                invite: request.invite,
                space_invite: request.space_invite,
                link_account: None,
                link_session: None,
            },
        )
        .await?;
    let mut response = Json(UrlResponse { url: step.location }).into_response();
    set_step_cookies(response.headers_mut(), step.cookies);
    Ok(response)
}

/// Finishes one external sign-in the provider answered.
async fn external_sign_in_callback(
    State(hosting): State<Arc<ControlPlane>>,
    AxumPath(provider): AxumPath<String>,
    Query(query): Query<ExternalCallbackQuery>,
    headers: HeaderMap,
) -> Result<Response, HostApiError> {
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_callback(
            &provider,
            &headers,
            &origin,
            ExternalCallback {
                state: query.state,
                code: query.code,
                error: query.error,
            },
        )
        .await?;
    Ok(redirect_step(step))
}

/// Appends one step's cookies to a response built elsewhere.
fn set_step_cookies(head: &mut axum::http::HeaderMap, cookies: Vec<String>) {
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            head.append(SET_COOKIE, value);
        }
    }
}

/// The wire name of one provider kind.
fn provider_kind_name(kind: neha::config::ExternalProviderKind) -> &'static str {
    match kind {
        neha::config::ExternalProviderKind::Google => "google",
        neha::config::ExternalProviderKind::GitHub => "github",
        neha::config::ExternalProviderKind::Microsoft => "microsoft",
        neha::config::ExternalProviderKind::Oidc => "oidc",
    }
}

/// Turns one external sign-in step into a redirect response.
fn redirect_step(step: ExternalStep) -> Response {
    let mut response = StatusCode::FOUND.into_response();
    let head = response.headers_mut();
    head.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    if let Ok(location) = HeaderValue::from_str(&step.location) {
        head.insert(axum::http::header::LOCATION, location);
    }
    for cookie in step.cookies {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            head.append(SET_COOKIE, value);
        }
    }
    response
}

/// Lists the external identities the signed-in Account has linked.
async fn list_identities(
    State(hosting): State<Arc<ControlPlane>>,
    HostAuthed { account, .. }: HostAuthed,
) -> Result<Json<IdentitiesResponse>, HostApiError> {
    let providers = hosting.external_providers();
    let identities = hosting
        .store
        .identities(account.id)
        .await?
        .into_iter()
        .map(|identity| {
            let provider = providers
                .iter()
                .find(|provider| provider.id == identity.provider_id);
            LinkedIdentityView {
                id: identity.id,
                kind: provider
                    .map_or("oidc", |provider| provider_kind_name(provider.kind))
                    .to_owned(),
                display_name: provider.map_or_else(
                    || identity.provider_id.clone(),
                    |provider| provider.brand_display_name().to_owned(),
                ),
                provider_id: identity.provider_id,
                email: identity.email,
                created_at: identity.created_at,
            }
        })
        .collect();
    Ok(Json(IdentitiesResponse { identities }))
}

/// Starts linking one provider to the signed-in Account.
async fn start_identity_link(
    State(hosting): State<Arc<ControlPlane>>,
    HostAuthed { account, session }: HostAuthed,
    AxumPath(provider): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_start(
            &provider,
            &headers,
            &origin,
            ExternalStart {
                return_to: None,
                invite: None,
                space_invite: None,
                link_account: Some(account.id),
                link_session: Some(session.id),
            },
        )
        .await?;
    let mut response = Json(UrlResponse { url: step.location }).into_response();
    set_step_cookies(response.headers_mut(), step.cookies);
    Ok(response)
}

#[derive(Deserialize)]
struct CompleteLinkRequest {
    token: String,
}

/// Finishes one link the provider proved, from the browser that started it.
async fn complete_identity_link(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    HostAuthed { account, session }: HostAuthed,
    Json(request): Json<CompleteLinkRequest>,
) -> Result<Json<LinkedIdentityResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let provider_id = hosting
        .complete_identity_link(&account, &session, &request.token)
        .await?;
    Ok(Json(LinkedIdentityResponse { provider_id }))
}

/// Removes one external identity, refusing the Account's last way in.
async fn remove_linked_identity(
    State(hosting): State<Arc<ControlPlane>>,
    HostAuthed { account, .. }: HostAuthed,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    let identity: Id = id
        .parse()
        .map_err(|_| HostApiError::invalid("enter a linked account identifier"))?;
    // A way in counts only when this Deployment can actually offer it.
    let providers: Vec<&str> = hosting
        .external_providers()
        .iter()
        .map(|provider| provider.id.as_str())
        .collect();
    hosting
        .store
        .unlink_identity(
            account.id,
            identity,
            hosting.password_login(),
            hosting.mailer().is_some(),
            &providers,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn login(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<LoginRequest>,
) -> Result<Response, HostApiError> {
    require_password_login(&hosting)?;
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
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

async fn login_totp(
    State(hosting): State<Arc<ControlPlane>>,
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
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

async fn list_passkeys(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<Vec<crate::passkey::PasskeyView>>, HostApiError> {
    let passkeys = hosting
        .list_passkeys(authed.account.id, authed.session.id)
        .await?;
    Ok(Json(passkeys))
}

async fn start_passkey_registration(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::CreationChallengeResponse>>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (challenge, options) = hosting
        .start_passkey_registration(&headers, &authed.account, &authed.session)
        .await?;
    Ok(Json(PasskeyOptions { challenge, options }))
}

async fn finish_passkey_registration(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<PasskeyRegisterFinish>,
) -> Result<Json<crate::passkey::PasskeyView>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let passkey = hosting
        .finish_passkey_registration(
            &headers,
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
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginStart>,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::RequestChallengeResponse>>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .start_passkey_login(&headers, source, &request.identifier)
        .await?
        .map(|(challenge, options)| Json(PasskeyOptions { challenge, options }))
        .ok_or_else(|| HostApiError::unauthorized("the sign-in was refused"))
}

async fn finish_passkey_login(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginFinish>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let Some((account, token)) = hosting
        .finish_passkey_login(&headers, source, &request.challenge, &request.credential)
        .await?
    else {
        return Err(HostApiError::unauthorized("the sign-in was refused"));
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

async fn rename_passkey(
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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
    // A remote command line must receive a link another device can open. The
    // request's own origin names that device's route; only the fallback (a
    // request without a Host) uses the sharing origin.
    let verification_origin = hosting
        .request_origin(&headers)
        .map(|origin| origin.origin)
        .unwrap_or_else(|| hosting.sharing_origin());
    Ok(Json(json!({
        "device": started.device,
        "code": started.code,
        "expires_in": neha::identity::PAIRING_TTL_SECS,
        "interval": neha::identity::PAIRING_POLL_SECS,
        "verification_url": format!(
            "{}/device?code={}",
            verification_origin.trim_end_matches('/'),
            neha::identity::display_code(&started.code)
        ),
    })))
}

async fn poll_device_login(
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let preview = hosting
        .preview_device_login(authed.account.id, &request.code)
        .await?;
    let mut body = json!({
        "client": preview.client,
        "expires_in": preview.expires_in,
        "invitation": preview.invitation,
    });
    if let Some(kind) = preview.client_kind {
        body["client_kind"] = json!(kind);
    }
    if let Some(space) = preview.space {
        body["space"] = json!({
            "space_name": space.space_name,
            "inviter": space.inviter,
            "role": space.role,
        });
    }
    Ok(Json(body))
}

async fn approve_device_login(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<Json<DeviceApprovalResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let approval = hosting
        .approve_device_login(&authed.account, &authed.session, &request.code)
        .await?;
    Ok(Json(DeviceApprovalResponse {
        account: approval.account,
        already_bound: approval.already_bound,
    }))
}

async fn deny_device_login(
    State(hosting): State<Arc<ControlPlane>>,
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

/// The cookie name a phone's binding cookie uses.
fn connect_cookie_name(secure: bool) -> &'static str {
    if secure {
        "__Secure-neha_connect"
    } else {
        "neha_connect"
    }
}

/// The `Set-Cookie` value that binds one phone to its pending request.
fn connect_cookie(device: &str, secret: &str, secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{}={device}.{secret}; Path=/api/host/connect; HttpOnly; SameSite=Strict; \
         Max-Age=900{secure_attr}",
        connect_cookie_name(secure),
    )
}

/// Opens one pairing nonce for the signed-in computer.
async fn create_connect_pair(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<ConnectPairResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let Some(base) = hosting.connect_origin() else {
        return Err(HostApiError::invalid(
            "remote access is not enabled for this Space",
        ));
    };
    let pair = hosting
        .create_connect_pair(authed.account.id, &base)
        .await?;
    Ok(Json(ConnectPairResponse {
        nonce: pair.nonce,
        connect_url: pair.connect_url,
        expires_in: pair.expires_in,
    }))
}

/// Mints one self-hosted direct pairing code for a signed-in Account.
///
/// Only the direct runtime decides whether the caller may pair a device; the
/// Host API never holds the P2P identity key or mints the code itself.
async fn create_direct_pair(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DirectPairRequest>,
) -> Result<Json<DirectPairResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let kind = if request.computer_pair {
        super::direct::DirectPairKind::Computer
    } else {
        super::direct::DirectPairKind::Client
    };
    let code = hosting.direct_pair_code(authed.account.id, kind).await?;
    Ok(Json(DirectPairResponse {
        code: code.code,
        expires_in: code.expires_in,
        pair_id: code.pair_id,
    }))
}

/// Reports where one self-hosted direct pairing code stands for the Account
/// that minted it.
///
/// Another Account's handle, an unknown one, or one that lapsed long ago is
/// `404`: the answer never reveals that someone else's code exists.
async fn direct_pair_state(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(pair_id): AxumPath<String>,
) -> Result<Json<DirectPairState>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let status = hosting
        .direct_pair_state(authed.account.id, &pair_id)
        .await?;
    Ok(Json(DirectPairState {
        state: status.state.as_str().to_owned(),
        expires_in: status.expires_in,
    }))
}

/// Reports what one pairing nonce's phone is doing.
async fn connect_pair_state(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(nonce): AxumPath<String>,
) -> Result<Json<ConnectPairState>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let status = hosting
        .connect_pair_status(authed.account.id, &nonce)
        .await?;
    Ok(Json(ConnectPairState {
        state: status.state.to_owned(),
        code: status.code,
        client: status.client,
        expires_in: status.expires_in,
    }))
}

/// Starts one phone's browser connection.
async fn start_browser_connect(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<BrowserConnectStart>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let client = super::connect::client_name_from_user_agent(user_agent);
    if !super::connect::valid_client_name(&client) {
        return Err(HostApiError::invalid("the client name is not usable"));
    }
    let pair = request
        .pair
        .as_deref()
        .map(str::trim)
        .filter(|pair| !pair.is_empty());
    let space_invite = request
        .space_invite
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty());
    // A browser page always sends `Origin`; only a main process asking without
    // one may name the Desktop client.
    let client_kind = if headers.contains_key(ORIGIN) {
        None
    } else {
        request.client_kind.as_deref()
    };
    let started = hosting
        .start_browser_connect_with(source, &client, pair, space_invite, client_kind)
        .await?;
    let secure = hosting
        .request_origin(&headers)
        .is_some_and(|origin| origin.secure);
    let mut response = Json(BrowserConnectStarted {
        device: started.device.clone(),
        code: started.code,
        expires_in: started.expires_in,
        interval: neha::identity::PAIRING_POLL_SECS,
    })
    .into_response();
    set_cookie(
        &mut response,
        connect_cookie(&started.device, &started.secret, secure),
    );
    Ok(response)
}

/// Polls one phone's pending request and delivers the approved Session.
async fn poll_browser_connect(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    AxumPath(device): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    if !pairing_device(&device) {
        return Err(HostApiError::not_found("no such connect request"));
    }
    let secure = hosting
        .request_origin(&headers)
        .is_some_and(|origin| origin.secure);
    let Some(binding) = super::cookie_token(&headers, connect_cookie_name(secure)) else {
        return Err(HostApiError::not_found("no such connect request"));
    };
    let Some((bound_device, secret)) = binding.split_once('.') else {
        return Err(HostApiError::not_found("no such connect request"));
    };
    // The path and the binding must name the same request: one browser's
    // cookie cannot poll another's device.
    if bound_device != device || !pairing_secret(secret) {
        return Err(HostApiError::not_found("no such connect request"));
    }
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let polled = match hosting.poll_browser_connect(source, &device, secret).await {
        Ok(polled) => polled,
        Err(error) => {
            // A decided or unknown request can never poll again; drop the
            // binding with the refusal. Transient failures keep it for a
            // retry after the phone has its answer.
            let terminal = matches!(
                error,
                HostingError::NotFound(_) | HostingError::Forbidden(_)
            );
            let mut response = HostApiError::from(error).into_response();
            if terminal {
                set_cookie(&mut response, connect_cookie_cleared(secure));
            }
            return Ok(response);
        }
    };
    let mut response = match polled {
        super::connect::ConnectPoll::Pending => Json(BrowserConnectPolled {
            status: "pending".to_owned(),
            account: None,
        })
        .into_response(),
        super::connect::ConnectPoll::Denied => {
            let mut response = Json(BrowserConnectPolled {
                status: "denied".to_owned(),
                account: None,
            })
            .into_response();
            set_cookie(&mut response, connect_cookie_cleared(secure));
            response
        }
        super::connect::ConnectPoll::Approved { account, token } => {
            let mut response = Json(BrowserConnectPolled {
                status: "approved".to_owned(),
                account: Some(account),
            })
            .into_response();
            set_cookie(&mut response, hosting.session_cookie(&headers, &token));
            set_cookie(&mut response, connect_cookie_cleared(secure));
            response
        }
    };
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// The `Set-Cookie` value that clears one phone's binding.
fn connect_cookie_cleared(secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{}=; Path=/api/host/connect; HttpOnly; SameSite=Strict; Max-Age=0{secure_attr}",
        connect_cookie_name(secure),
    )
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

async fn reset_password(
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

async fn change_password(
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

async fn request_account_email_verification(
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

async fn verify_account_email(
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

async fn request_email_change(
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
            request.totp.as_deref(),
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

async fn confirm_email_change(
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

async fn logout(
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

async fn list_sessions(
    State(hosting): State<Arc<ControlPlane>>,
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

// This is deliberately not a flag on logout: an older host must never
// interpret the request as a sign-out of this client. Never clear its cookie.
async fn revoke_other_sessions(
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

async fn revoke_session(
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

async fn request_email_otp(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<RequestEmailOtpRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .request_email_otp(source, &request.email, mail_locale(&headers))
        .await?;
    Ok(Json(json!({ "sent": true })))
}

async fn verify_email_otp(
    State(hosting): State<Arc<ControlPlane>>,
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
            set_cookie(&mut response, hosting.session_cookie(&headers, &token));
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
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<OpenRegisterRequest>,
) -> Result<Response, HostApiError> {
    require_password_login(&hosting)?;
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
    set_cookie(
        &mut response,
        hosting.session_cookie(&headers, &registered.token),
    );
    Ok(response)
}

async fn admin_get_admission(
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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

async fn admin_test_mail(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    authed: HostAuthed,
    Json(request): Json<MailTestRequest>,
) -> Result<Json<MailTestResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let operator = hosting
        .require_fresh_operator(&authed.account, "only an Operator can test email delivery")
        .await?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let locale = mail_locale(&headers);
    match hosting
        .send_test_mail(&operator, source, &request.to, locale)
        .await
    {
        Ok(()) => Ok(Json(MailTestResponse { sent: true })),
        Err(MailTestError::Unconfigured) => {
            Err(HostingError::Message(super::EMAIL_UNCONFIGURED.to_owned()).into())
        }
        Err(MailTestError::Gateway { detail, .. }) => Err(HostApiError::bad_gateway(detail)),
        Err(MailTestError::Hosting(error)) => Err(error.into()),
    }
}

async fn admin_accounts(
    State(hosting): State<Arc<ControlPlane>>,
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

async fn update_account(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<UpdateAccountRequest>,
) -> Result<Json<AdminAccountView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let account = hosting
        .update_account(&authed.account, id, request.disabled, request.space_quota)
        .await?;
    let has_authenticator = hosting.has_authenticator(account.id).await?;
    Ok(Json(AdminAccountView {
        account,
        has_authenticator,
    }))
}

async fn admin_spaces(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminSpacesResponse>, HostApiError> {
    let spaces = hosting.admin_spaces(&authed.account).await?;
    let spaces = spaces
        .iter()
        .map(|(space, owner_email)| admin_space_json(space, owner_email))
        .collect();
    Ok(Json(AdminSpacesResponse { spaces }))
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
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminCatalogResponse>, HostApiError> {
    let vendors = hosting.admin_list_catalog_vendors(&authed.account).await?;
    Ok(Json(AdminCatalogResponse { vendors }))
}

async fn admin_list_deployment_providers(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminProvidersResponse>, HostApiError> {
    let (config, providers) = hosting
        .admin_list_deployment_providers(&authed.account)
        .await?;
    Ok(Json(AdminProvidersResponse { config, providers }))
}

async fn admin_add_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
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

async fn admin_update_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(patch): Json<super::AdminUpdateProviderRequest>,
) -> Result<Json<AdminProviderUpdatedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let provider = hosting
        .admin_update_deployment_provider(&authed.account, id, patch)
        .await?;
    Ok(Json(AdminProviderUpdatedResponse { provider }))
}

async fn admin_test_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<super::AdminProviderTestResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let result = hosting
        .admin_test_deployment_provider(&authed.account, id)
        .await?;
    Ok(Json(result))
}

async fn admin_delete_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminModelsResponse>, HostApiError> {
    let (config, models) = hosting
        .admin_list_deployment_models(&authed.account)
        .await?;
    Ok(Json(AdminModelsResponse { config, models }))
}

async fn admin_update_deployment_model(
    State(hosting): State<Arc<ControlPlane>>,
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

async fn admin_system(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<AdminSystemView>, HostApiError> {
    hosting
        .require_fresh_operator(
            &authed.account,
            "only an Operator views Deployment system details",
        )
        .await?;
    let request_origin = hosting
        .request_origin(&headers)
        .map(|origin| origin.origin)
        .unwrap_or_else(|| hosting.public_origin());
    let domain = reqwest::Url::parse(&request_origin)
        .ok()
        .and_then(|origin| origin.host_str().map(str::to_owned))
        .unwrap_or_else(|| hosting.domain().to_owned());
    let (mail_configured, mail_transport, mail_from) = match hosting.mailer() {
        Some(mailer) => (
            true,
            Some(
                match &mailer.transport {
                    crate::types::MailTransport::Http { .. } => "http",
                    crate::types::MailTransport::Smtp(_) => "smtp",
                }
                .to_owned(),
            ),
            Some(mailer.from.clone()),
        ),
        None => (false, None, None),
    };
    let storage_backend = match &hosting.storage {
        neha::config::Storage::Local => "local",
        neha::config::Storage::S3(_) => "s3",
    };
    let workers_enabled = hosting.config.worker_config.is_some();
    let workers_always_on = hosting
        .config
        .worker_config
        .as_ref()
        .is_some_and(neha_supervisor_client::WorkerConfig::always_on);
    let deployment_mode = hosting.proxy.deployment();
    let address_mode = match &hosting.policy.address_mode {
        neha::config::AddressMode::SingleOrigin { .. } => {
            neha::deployment::AddressMode::SingleOrigin
        }
        neha::config::AddressMode::Subdomain { .. } => neha::deployment::AddressMode::Subdomain,
    };
    let ux_mode = match hosting.policy.ux_mode {
        neha::config::UxMode::Single => neha::deployment::UxMode::Single,
        neha::config::UxMode::Multi => neha::deployment::UxMode::Multi,
    };
    let passkey_enabled = passkey_enabled(&request_origin);
    Ok(Json(AdminSystemView {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        schema_version: hosting.host_schema_version,
        deployment_mode,
        address_mode,
        ux_mode,
        domain,
        origin: request_origin,
        database_backend: hosting.store.backend_name().to_owned(),
        storage_backend: storage_backend.to_owned(),
        require_email: hosting.policy.security.require_email,
        password_login: hosting.password_login(),
        passkey_enabled,
        external_providers: hosting
            .external_providers()
            .iter()
            .map(|provider| ExternalProviderView {
                id: provider.id.clone(),
                kind: match provider.kind {
                    neha::config::ExternalProviderKind::Google => "google",
                    neha::config::ExternalProviderKind::GitHub => "github",
                    neha::config::ExternalProviderKind::Microsoft => "microsoft",
                    neha::config::ExternalProviderKind::Oidc => "oidc",
                }
                .to_owned(),
                display_name: provider.brand_display_name().to_owned(),
            })
            .collect(),
        mail_configured,
        mail_transport,
        mail_from,
        workers_enabled,
        workers_always_on,
        allow_private_endpoints: hosting.policy.security.allow_private_endpoints,
        outbound_proxy_configured: hosting.policy.security.outbound_proxy.is_some(),
        max_spaces: hosting.policy.max_spaces,
    }))
}

async fn admin_get_billing_config(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<BillingConfigResponse>, HostApiError> {
    let config = hosting.admin_billing_config(&authed.account).await?;
    Ok(Json(BillingConfigResponse { config }))
}

async fn admin_update_billing_config(
    State(hosting): State<Arc<ControlPlane>>,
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

async fn admin_get_plugin_settings(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminPluginSettingsView>, HostApiError> {
    let settings = hosting.plugin_settings(&authed.account).await?;
    Ok(Json(settings))
}

async fn admin_update_plugin_settings(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(settings): Json<AdminPluginSettings>,
) -> Result<Json<AdminPluginSettingsView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let view = hosting
        .update_plugin_settings(&authed.account, settings)
        .await?;
    Ok(Json(view))
}

async fn admin_reset_plugin_settings(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<AdminPluginSettingsView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let view = hosting.reset_plugin_settings(&authed.account).await?;
    Ok(Json(view))
}

async fn admin_list_oauth_clients(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<Vec<AdminMcpOAuthClientView>>, HostApiError> {
    let clients = hosting.oauth_clients(&authed.account).await?;
    Ok(Json(clients))
}

async fn admin_add_oauth_client(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(input): Json<AdminMcpOAuthClientInput>,
) -> Result<Json<AdminMcpOAuthClientView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let client = hosting.add_oauth_client(&authed.account, input).await?;
    Ok(Json(client))
}

async fn admin_update_oauth_client(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<AdminMcpOAuthClientInput>,
) -> Result<Json<AdminMcpOAuthClientView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let client = hosting
        .update_oauth_client(&authed.account, &id, input)
        .await?;
    Ok(Json(client))
}

async fn admin_delete_oauth_client(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    hosting.delete_oauth_client(&authed.account, &id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn admin_reset_oauth_clients(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<Vec<AdminMcpOAuthClientView>>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let clients = hosting.reset_oauth_clients(&authed.account).await?;
    Ok(Json(clients))
}

async fn admin_list_space_credits(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminCreditsOverview>, HostApiError> {
    let overview = hosting.admin_list_space_credits(&authed.account).await?;
    Ok(Json(overview))
}

async fn admin_space_credit_detail(
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<CreditAdjustRequest>,
) -> Result<Json<AdminCreditAdjustmentResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let amount = request.resolve_micro_usd()?;
    let credit = hosting
        .admin_grant_space_credit(&authed.account, id, amount, request.note.as_deref())
        .await?;
    Ok(Json(AdminCreditAdjustmentResponse {
        credit: (&credit).into(),
    }))
}

async fn admin_revoke_space_credit(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<CreditAdjustRequest>,
) -> Result<Json<AdminCreditAdjustmentResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let amount = request.resolve_micro_usd()?;
    let credit = hosting
        .admin_revoke_space_credit(&authed.account, id, amount, request.note.as_deref())
        .await?;
    Ok(Json(AdminCreditAdjustmentResponse {
        credit: (&credit).into(),
    }))
}

async fn admin_set_space_credit_suspended(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetCreditSuspendedRequest>,
) -> Result<Json<AdminCreditAdjustmentResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Space"))?;
    let credit = hosting
        .admin_set_space_credit_suspended(&authed.account, id, request.suspended)
        .await?;
    Ok(Json(AdminCreditAdjustmentResponse {
        credit: (&credit).into(),
    }))
}

async fn admin_deployment_usage(
    State(hosting): State<Arc<ControlPlane>>,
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
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<InvitationsResponse>, HostApiError> {
    let invitations = hosting.list_invitations(&authed.account).await?;
    Ok(Json(InvitationsResponse { invitations }))
}

async fn create_invitation(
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

async fn revoke_invitation(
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

async fn redeem_invitation(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    Json(request): Json<RedeemInvitationRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    require_password_login(&hosting)?;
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
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

async fn accept_invitation(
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

async fn lookup_space_invitation(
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

async fn verify_space_invitation(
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

async fn register_space_invitation(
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
                    "code": "member_provision_pending",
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

async fn accept_space_invitation(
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
async fn received_space_invitations(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<ReceivedSpaceInvitationsResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let invitations = hosting.received_space_invitations(&authed.account).await?;
    Ok(Json(ReceivedSpaceInvitationsResponse { invitations }))
}

/// Accepts one received direct invitation and answers the Space handoff URL.
async fn accept_received_space_invitation(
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
async fn decline_received_space_invitation(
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
async fn create_desktop_handoff(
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
async fn redeem_desktop_handoff(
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
