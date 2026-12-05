use super::super::*;

#[test]
fn a_delegated_space_refuses_every_local_identity_command() {
    for command in [
        CommandCall::AuthenticatorStart,
        CommandCall::AuthenticatorConfirm {
            code: "000000".to_owned(),
        },
        CommandCall::AuthenticatorRemove {
            code: "000000".to_owned(),
        },
        CommandCall::AuthenticatorReset { user: Id::new() },
        CommandCall::PasswordChange {
            current: "old-password".to_owned(),
            new: "new-password".to_owned(),
        },
        CommandCall::SessionList,
        CommandCall::SessionRevoke { session: Id::new() },
        CommandCall::SessionRevokeAll,
        CommandCall::InvitationCreate,
        CommandCall::InvitationList,
        CommandCall::InvitationRevoke {
            invitation: Id::new(),
        },
        CommandCall::DeviceApprove {
            code: "ABCD-EFGH".to_owned(),
        },
        CommandCall::DevicePreview {
            code: "ABCD-EFGH".to_owned(),
        },
        CommandCall::DeviceDeny {
            code: "ABCD-EFGH".to_owned(),
        },
    ] {
        assert!(
            super::super::changes_local_identity(&command),
            "{command:?} must be refused in a delegated Space"
        );
    }
}
