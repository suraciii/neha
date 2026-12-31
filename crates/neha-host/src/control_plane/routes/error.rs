//! The root domain's error and the Session every root endpoint shares.

use std::sync::Arc;

use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Json, Response};
use neha_host_api::HostErrorCode;
#[cfg(any(test, feature = "test-support"))]
use serde_json::Value;
use serde_json::json;

use super::{FREEZE_INCOMPLETE_MESSAGE, UNFREEZE_INCOMPLETE_MESSAGE};

use crate::control_plane::{ControlPlane, HostAccount, HostSession, HostingError};

/// An error the root domain answers.
pub struct HostApiError {
    pub(super) status: StatusCode,
    pub(super) code: HostErrorCode,
    pub(super) message: String,
}

impl HostApiError {
    /// Splits the error into the status, stable code, and message parts a
    /// sibling protocol layer reuses.
    pub(crate) fn into_parts(self) -> (StatusCode, &'static str, String) {
        (self.status, self.code.as_str(), self.message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: HostErrorCode::InvalidArgument,
            message: message.into(),
        }
    }

    pub fn password_too_short() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: HostErrorCode::PasswordTooShort,
            message: "a password is at least 8 characters".to_owned(),
        }
    }

    fn invalid_current_password() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: HostErrorCode::InvalidCurrentPassword,
            message: "the current password is not correct".to_owned(),
        }
    }

    fn invalid_email() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: HostErrorCode::InvalidEmail,
            message: "enter an email address, such as you@example.com".to_owned(),
        }
    }

    fn invalid_username(message: &str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: HostErrorCode::InvalidUsername,
            message: message.to_owned(),
        }
    }

    fn invalid_display_name() -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: HostErrorCode::InvalidDisplayName,
            message: "a display name is 1 to 64 characters".to_owned(),
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: HostErrorCode::Unauthorized,
            message: message.into(),
        }
    }

    /// The request is not allowed to perform this action.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: HostErrorCode::Forbidden,
            message: message.into(),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: HostErrorCode::Conflict,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: HostErrorCode::NotFound,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: HostErrorCode::Internal,
            message: message.into(),
        }
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: HostErrorCode::RateLimited,
            message: message.into(),
        }
    }

    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: HostErrorCode::Unavailable,
            message: message.into(),
        }
    }

    /// The channel existed before its retention window elapsed and is gone.
    pub fn gone(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::GONE,
            code: HostErrorCode::Gone,
            message: message.into(),
        }
    }

    /// The request body exceeded the endpoint's bound.
    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: HostErrorCode::PayloadTooLarge,
            message: message.into(),
        }
    }

    /// The request used an unsupported media type or content encoding.
    pub fn unsupported_media_type(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            code: HostErrorCode::UnsupportedMediaType,
            message: message.into(),
        }
    }

    /// The configured mail gateway refused the message.
    pub(super) fn bad_gateway(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            code: HostErrorCode::EmailFailed,
            message: message.into(),
        }
    }

    pub(super) fn name_taken() -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: HostErrorCode::NameTaken,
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
                code: HostErrorCode::EmailTaken,
                message: "that email is already registered".to_owned(),
            },
            HostingError::EmailUnchanged => Self {
                status: StatusCode::BAD_REQUEST,
                code: HostErrorCode::EmailUnchanged,
                message: "that is already your email".to_owned(),
            },
            HostingError::Host(super::HostError::UsernameTaken) => {
                Self::forbidden("that username is already registered")
            }
            HostingError::Host(super::HostError::AccountExists) => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::AccountExists,
                message: "an Account already uses that email; sign in to accept the invitation"
                    .to_owned(),
            },
            HostingError::Host(super::HostError::AddressTaken) => {
                Self::forbidden("that Space address is taken")
            }
            HostingError::Host(super::HostError::CustomHostTaken) => {
                Self::conflict("that custom domain is already assigned to another Space")
            }
            HostingError::Host(super::HostError::SpaceNotFound) => Self::not_found("no such Space"),
            HostingError::Host(super::HostError::SpaceOwnerCannotLeave) => {
                Self::forbidden("the Space Owner cannot leave")
            }
            HostingError::Host(super::HostError::MembershipCleanupPending) => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::MembershipCleanupPending,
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
                code: HostErrorCode::InvitationNotPending,
                message: super::HostError::InvitationNotPending.to_string(),
            },
            HostingError::Host(super::HostError::InvitationAlreadyPending) => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::InvitationAlreadyPending,
                message: super::HostError::InvitationAlreadyPending.to_string(),
            },
            HostingError::Host(super::HostError::InvitationLimitReached)
            | HostingError::InvitationLimitReached => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::InvitationLimitReached,
                message: "this Space already has the maximum number of pending direct invitations"
                    .to_owned(),
            },
            HostingError::EmailUnverified => Self {
                status: StatusCode::FORBIDDEN,
                code: HostErrorCode::EmailUnverified,
                message: "verify your email address before opening Space invitations".to_owned(),
            },
            HostingError::Host(super::HostError::RecipientAlreadyMember)
            | HostingError::RecipientAlreadyMember => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::AlreadyMember,
                message: "that Account is already a Member of this Space".to_owned(),
            },
            HostingError::DirectInvitationsUnavailable => Self {
                status: StatusCode::BAD_REQUEST,
                code: HostErrorCode::DirectInvitationsUnavailable,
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
                code: HostErrorCode::ConfirmationMismatch,
                message: "the Space name does not match".to_owned(),
            },
            HostingError::RestoreIncomplete => Self::conflict(
                "the Space could not be restored; it is still deleted and can be retried",
            ),
            HostingError::SpaceNameTaken => Self::name_taken(),
            HostingError::RegistrationClosed => Self {
                status: StatusCode::FORBIDDEN,
                code: HostErrorCode::RegistrationClosed,
                message: "open registration is closed; join with an invitation".to_owned(),
            },
            HostingError::CleanupPending => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::CleanupPending,
                message: "you have left this Space; cleanup will finish in the background"
                    .to_owned(),
            },
            HostingError::MemberRemovalCleanupPending => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::CleanupPending,
                message: "the member was removed; cleanup will finish in the background".to_owned(),
            },
            HostingError::Host(super::HostError::Token) => {
                Self::invalid("the setup token is not valid or has expired")
            }
            HostingError::PasswordTooShort => Self::password_too_short(),
            HostingError::InvalidCurrentPassword => Self::invalid_current_password(),
            HostingError::InvalidAuthenticatorCode => Self {
                status: StatusCode::BAD_REQUEST,
                code: HostErrorCode::InvalidAuthenticatorCode,
                message: "the authenticator code is not correct".to_owned(),
            },
            HostingError::Host(super::HostError::InvalidEmail) => Self::invalid_email(),
            HostingError::Host(super::HostError::OAuthClientUrlTaken) => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::OauthClientUrlTaken,
                message: super::HostError::OAuthClientUrlTaken.to_string(),
            },
            HostingError::Host(super::HostError::DeploymentProviderNotFound) => {
                Self::not_found("no such Deployment Provider")
            }
            HostingError::Host(super::HostError::DeploymentModelTaken(name)) => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::ModelExists,
                message: format!("Model {name:?} already exists on this Deployment Provider"),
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
                    code: HostErrorCode::InvalidEmailCode,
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
                code: HostErrorCode::SchemaUpgradeRequired,
                message: "Authenticator enrollment requires the completed Host schema upgrade"
                    .to_owned(),
            },
            HostingError::FreezeIncomplete(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::FreezeIncomplete,
                message: FREEZE_INCOMPLETE_MESSAGE.to_owned(),
            },
            HostingError::UnfreezeIncomplete(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::UnfreezeIncomplete,
                message: UNFREEZE_INCOMPLETE_MESSAGE.to_owned(),
            },
            HostingError::Unavailable(_) => Self::internal("the Space could not be opened"),
            HostingError::SpaceRefused { .. } => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::SpaceStoreRefused,
                message: "the Space cannot be opened safely; restore it from a backup".to_owned(),
            },
            HostingError::ComputePoolUnavailable(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::SpaceCreationUnavailable,
                message: "Space creation is temporarily unavailable; retry later".to_owned(),
            },
            HostingError::NotificationPending => Self {
                status: StatusCode::ACCEPTED,
                code: HostErrorCode::NotificationPending,
                message: "the Space notification is pending".to_owned(),
            },
            HostingError::MemberProvisionPending => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::MemberProvisionPending,
                message: "the Space Owner is not ready; retry joining with the same Space name"
                    .to_owned(),
            },
            HostingError::DirectoryUnavailable => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::SpaceDirectoryUnavailable,
                message: "the Space directory is unavailable; try again".to_owned(),
            },
            HostingError::AccountDirectoryUnavailable(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: HostErrorCode::AccountDirectoryUnavailable,
                message: "the Account Space directory is unavailable; try again".to_owned(),
            },
            HostingError::PasswordLoginDisabled => Self {
                status: StatusCode::FORBIDDEN,
                code: HostErrorCode::PasswordLoginDisabled,
                message: "this deployment signs Users in through an external provider".to_owned(),
            },
            HostingError::ExternalSignInUnavailable | HostingError::ExternalRefused(_) => Self {
                status: StatusCode::FORBIDDEN,
                code: HostErrorCode::ExternalSignInRefused,
                message: error.to_string(),
            },
            HostingError::Host(super::HostError::IdentityMissing) => {
                Self::not_found("no such linked account")
            }
            HostingError::Host(super::HostError::LastSignInMethod) => Self {
                status: StatusCode::BAD_REQUEST,
                code: HostErrorCode::LastSignInMethod,
                message: "that is the only way this Account can sign in".to_owned(),
            },
            HostingError::IdentityTaken => Self {
                status: StatusCode::CONFLICT,
                code: HostErrorCode::IdentityTaken,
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

/// A router state that carries the Control Plane beside an opaque runtime
/// handle (the Space-lifecycle router's `Weak` to its runtime).
impl<T> HostState for (Arc<ControlPlane>, T) {
    fn control_plane(&self) -> &ControlPlane {
        &self.0
    }
}

impl<S: HostState + Send + Sync> FromRequestParts<S> for HostAuthed {
    type Rejection = HostApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let hosting = state.control_plane();
        let authenticated = match neha_net::credentials::request_credential(&parts.headers) {
            Ok(Some(token)) => hosting
                .sessions()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_space_store_answers_a_structured_503() {
        let (status, body) = HostApiError::from(HostingError::SpaceRefused {
            space_id: neha::id::Id::new(),
            reason: "previous projection rebuild did not finish".to_owned(),
        })
        .into_test_body();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["code"], json!("space_store_refused"));
    }
}
