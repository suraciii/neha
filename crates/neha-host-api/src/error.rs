//! Stable HTTP error codes for the Control Plane (`/api/host/*`).
//!
//! Every Control Plane HTTP refusal carries one of these codes. Clients branch
//! on the code and never on the English fallback message.

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A stable Control Plane HTTP error code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "host.ts")]
#[serde(rename_all = "snake_case")]
pub enum HostErrorCode {
    /// A request parameter or payload is missing or malformed.
    InvalidArgument,
    /// The proposed password is shorter than the minimum length.
    PasswordTooShort,
    /// The current password did not match during a credential change.
    InvalidCurrentPassword,
    /// The supplied email address is malformed.
    InvalidEmail,
    /// The supplied username is malformed.
    InvalidUsername,
    /// The supplied display name is outside the allowed bounds.
    InvalidDisplayName,
    /// The caller is not authenticated or their sign-in was refused.
    Unauthorized,
    /// The caller is authenticated but lacks authority for this action.
    Forbidden,
    /// The request conflicts with the resource's current state.
    Conflict,
    /// The requested resource does not exist.
    NotFound,
    /// The deployment hit an internal error.
    Internal,
    /// The caller sent too many requests.
    RateLimited,
    /// A deployment dependency is temporarily unavailable.
    Unavailable,
    /// The resource expired past its retention window and is gone.
    Gone,
    /// The request body exceeded the endpoint's size bound.
    PayloadTooLarge,
    /// The request used an unsupported media type or content encoding.
    UnsupportedMediaType,
    /// The configured mail gateway refused the message.
    EmailFailed,
    /// The chosen display name is already taken in the Space.
    NameTaken,
    /// The email address is already registered to an Account.
    EmailTaken,
    /// The requested new email is already the Account's current email.
    EmailUnchanged,
    /// An Account already uses the invitation email; sign in instead.
    AccountExists,
    /// A previous membership cleanup is still pending for this Account/Space.
    MembershipCleanupPending,
    /// The Space invitation is no longer pending.
    InvitationNotPending,
    /// The recipient already has a pending invitation to this Space.
    InvitationAlreadyPending,
    /// The Space reached its limit of pending direct invitations.
    InvitationLimitReached,
    /// The caller must verify their email before managing Space invitations.
    EmailUnverified,
    /// The Account is already a Member of the Space.
    AlreadyMember,
    /// Direct invitations are not available on this Deployment.
    DirectInvitationsUnavailable,
    /// The typed Space confirmation name did not match.
    ConfirmationMismatch,
    /// Open registration is closed; joining requires an invitation.
    RegistrationClosed,
    /// Membership ended and remaining cleanup will finish in the background.
    CleanupPending,
    /// The supplied authenticator code is not valid.
    InvalidAuthenticatorCode,
    /// An OAuth client with that URL is already registered.
    OauthClientUrlTaken,
    /// A Model with that name already exists on the Deployment Provider.
    ModelExists,
    /// The email verification or sign-in code is not valid or has expired.
    InvalidEmailCode,
    /// Authenticator enrollment requires the completed Host schema upgrade.
    SchemaUpgradeRequired,
    /// Freezing the Space could not finish; retry later.
    FreezeIncomplete,
    /// Unfreezing the Space could not finish; retry later.
    UnfreezeIncomplete,
    /// The Space store cannot be opened safely and must be restored from backup.
    SpaceStoreRefused,
    /// Space creation is temporarily unavailable because the compute pool is unavailable.
    SpaceCreationUnavailable,
    /// The Space notification is still pending in the background.
    NotificationPending,
    /// The Space Owner is not ready to provision the Member yet; retry joining.
    MemberProvisionPending,
    /// The Space directory is temporarily unavailable.
    SpaceDirectoryUnavailable,
    /// The Account Space directory is temporarily unavailable.
    AccountDirectoryUnavailable,
    /// Password login is disabled because the Deployment uses an external provider.
    PasswordLoginDisabled,
    /// External identity provider sign-in is unavailable or refused the login.
    ExternalSignInRefused,
    /// The caller tried to remove their Account's only remaining sign-in method.
    LastSignInMethod,
    /// That external identity is already linked to another Account.
    IdentityTaken,
}

impl HostErrorCode {
    /// Every error code the Control Plane HTTP surface can emit.
    pub const ALL: [Self; 48] = [
        Self::InvalidArgument,
        Self::PasswordTooShort,
        Self::InvalidCurrentPassword,
        Self::InvalidEmail,
        Self::InvalidUsername,
        Self::InvalidDisplayName,
        Self::Unauthorized,
        Self::Forbidden,
        Self::Conflict,
        Self::NotFound,
        Self::Internal,
        Self::RateLimited,
        Self::Unavailable,
        Self::Gone,
        Self::PayloadTooLarge,
        Self::UnsupportedMediaType,
        Self::EmailFailed,
        Self::NameTaken,
        Self::EmailTaken,
        Self::EmailUnchanged,
        Self::AccountExists,
        Self::MembershipCleanupPending,
        Self::InvitationNotPending,
        Self::InvitationAlreadyPending,
        Self::InvitationLimitReached,
        Self::EmailUnverified,
        Self::AlreadyMember,
        Self::DirectInvitationsUnavailable,
        Self::ConfirmationMismatch,
        Self::RegistrationClosed,
        Self::CleanupPending,
        Self::InvalidAuthenticatorCode,
        Self::OauthClientUrlTaken,
        Self::ModelExists,
        Self::InvalidEmailCode,
        Self::SchemaUpgradeRequired,
        Self::FreezeIncomplete,
        Self::UnfreezeIncomplete,
        Self::SpaceStoreRefused,
        Self::SpaceCreationUnavailable,
        Self::NotificationPending,
        Self::MemberProvisionPending,
        Self::SpaceDirectoryUnavailable,
        Self::AccountDirectoryUnavailable,
        Self::PasswordLoginDisabled,
        Self::ExternalSignInRefused,
        Self::LastSignInMethod,
        Self::IdentityTaken,
    ];

    /// Returns the canonical wire slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::PasswordTooShort => "password_too_short",
            Self::InvalidCurrentPassword => "invalid_current_password",
            Self::InvalidEmail => "invalid_email",
            Self::InvalidUsername => "invalid_username",
            Self::InvalidDisplayName => "invalid_display_name",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::Conflict => "conflict",
            Self::NotFound => "not_found",
            Self::Internal => "internal",
            Self::RateLimited => "rate_limited",
            Self::Unavailable => "unavailable",
            Self::Gone => "gone",
            Self::PayloadTooLarge => "payload_too_large",
            Self::UnsupportedMediaType => "unsupported_media_type",
            Self::EmailFailed => "email_failed",
            Self::NameTaken => "name_taken",
            Self::EmailTaken => "email_taken",
            Self::EmailUnchanged => "email_unchanged",
            Self::AccountExists => "account_exists",
            Self::MembershipCleanupPending => "membership_cleanup_pending",
            Self::InvitationNotPending => "invitation_not_pending",
            Self::InvitationAlreadyPending => "invitation_already_pending",
            Self::InvitationLimitReached => "invitation_limit_reached",
            Self::EmailUnverified => "email_unverified",
            Self::AlreadyMember => "already_member",
            Self::DirectInvitationsUnavailable => "direct_invitations_unavailable",
            Self::ConfirmationMismatch => "confirmation_mismatch",
            Self::RegistrationClosed => "registration_closed",
            Self::CleanupPending => "cleanup_pending",
            Self::InvalidAuthenticatorCode => "invalid_authenticator_code",
            Self::OauthClientUrlTaken => "oauth_client_url_taken",
            Self::ModelExists => "model_exists",
            Self::InvalidEmailCode => "invalid_email_code",
            Self::SchemaUpgradeRequired => "schema_upgrade_required",
            Self::FreezeIncomplete => "freeze_incomplete",
            Self::UnfreezeIncomplete => "unfreeze_incomplete",
            Self::SpaceStoreRefused => "space_store_refused",
            Self::SpaceCreationUnavailable => "space_creation_unavailable",
            Self::NotificationPending => "notification_pending",
            Self::MemberProvisionPending => "member_provision_pending",
            Self::SpaceDirectoryUnavailable => "space_directory_unavailable",
            Self::AccountDirectoryUnavailable => "account_directory_unavailable",
            Self::PasswordLoginDisabled => "password_login_disabled",
            Self::ExternalSignInRefused => "external_sign_in_refused",
            Self::LastSignInMethod => "last_sign_in_method",
            Self::IdentityTaken => "identity_taken",
        }
    }
}

impl fmt::Display for HostErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::HostErrorCode;

    const GOLDEN: [&str; 48] = [
        "invalid_argument",
        "password_too_short",
        "invalid_current_password",
        "invalid_email",
        "invalid_username",
        "invalid_display_name",
        "unauthorized",
        "forbidden",
        "conflict",
        "not_found",
        "internal",
        "rate_limited",
        "unavailable",
        "gone",
        "payload_too_large",
        "unsupported_media_type",
        "email_failed",
        "name_taken",
        "email_taken",
        "email_unchanged",
        "account_exists",
        "membership_cleanup_pending",
        "invitation_not_pending",
        "invitation_already_pending",
        "invitation_limit_reached",
        "email_unverified",
        "already_member",
        "direct_invitations_unavailable",
        "confirmation_mismatch",
        "registration_closed",
        "cleanup_pending",
        "invalid_authenticator_code",
        "oauth_client_url_taken",
        "model_exists",
        "invalid_email_code",
        "schema_upgrade_required",
        "freeze_incomplete",
        "unfreeze_incomplete",
        "space_store_refused",
        "space_creation_unavailable",
        "notification_pending",
        "member_provision_pending",
        "space_directory_unavailable",
        "account_directory_unavailable",
        "password_login_disabled",
        "external_sign_in_refused",
        "last_sign_in_method",
        "identity_taken",
    ];

    #[test]
    fn every_host_error_code_matches_its_golden_slug() {
        let slugs: Vec<&str> = HostErrorCode::ALL
            .iter()
            .map(|code| code.as_str())
            .collect();
        assert_eq!(slugs, GOLDEN);
        for (code, slug) in HostErrorCode::ALL.iter().zip(GOLDEN) {
            assert_eq!(serde_json::to_string(code).unwrap(), format!("\"{slug}\""));
            assert_eq!(
                serde_json::from_str::<HostErrorCode>(&format!("\"{slug}\"")).unwrap(),
                *code
            );
        }
    }
}
