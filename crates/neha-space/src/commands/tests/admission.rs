//! The second-layer command classification and the first-layer write gate.

use super::super::admission::Access;
use super::super::*;
use super::test_support::*;
use neha::surface::CommandCall;

#[test]
fn the_command_spec_classifies_every_variant_once() {
    // variant and no wildcard, so the compiler proves coverage; the counts
    // prove an arm was not duplicated or dropped without updating this pin.
    assert_eq!(
        super::super::admission::SPEC_READ_ARMS,
        73,
        "reads include Board Library, Space Info, Feature Flags, Chat Suggestions, Catalog Search, the digest snapshot, and the owner's Computer MCP configuration"
    );
    assert_eq!(
        super::super::admission::SPEC_WRITE_ARMS,
        125,
        "every other command is a write, including Labs toggles, Standing Work creation, the digest watermark, Library pins, and the owner's Computer MCP configuration save"
    );
    assert_eq!(
        super::super::admission::SPEC_ARMS,
        198,
        "CommandCall's variant count"
    );
}

#[test]
fn chat_suggestions_is_a_read_gated_by_the_protocol_handshake() {
    // The command arrived with protocol 40; the client's hello version gates
    // it, so the admission table carries no extra connection capability.
    let command = CommandCall::ChatSuggestions {
        bot: Id::new(),
        locale: Some("zh".to_owned()),
    };
    let access = spec(&command);
    assert_eq!(access.access, Access::Read);
    assert_eq!(access.capability, None);
}

#[test]
fn showing_a_skill_and_listing_mcp_tools_are_reads() {
    // Both handlers only read state; a pending legacy import must not refuse
    // them. They were missing from the old hand-written read-only table.
    assert_eq!(
        spec(&CommandCall::SkillDetail {
            skill: Id::new(),
            script: None,
        })
        .access,
        Access::Read
    );
    assert_eq!(
        spec(&CommandCall::McpTools { server: Id::new() }).access,
        Access::Read
    );
    // A related read stays a read for contrast.
    assert_eq!(
        spec(&CommandCall::SkillList { bot: None }).access,
        Access::Read
    );
}

#[test]
fn an_app_resource_read_is_a_read_but_an_app_call_is_a_write() {
    // A resource read relays one `ui://` document and writes nothing, so a
    // pending legacy secret import does not block it.
    let read = CommandCall::McpAppResource(neha::surface::McpAppResource {
        message: Id::new(),
        uri: "ui://docs/app".to_owned(),
    });
    assert_eq!(spec(&read).access, Access::Read);

    // A tool call may change the server's data, so it stays a write and fails
    // closed like every other command that is not a read.
    let call = CommandCall::McpAppCall(neha::surface::McpAppCall {
        message: Id::new(),
        tool: "wipe".to_owned(),
        arguments: json!({}),
        confirmed: true,
    });
    assert_eq!(spec(&call).access, Access::Write);
}

#[test]
fn the_spec_keeps_each_protocol_capability() {
    use neha::surface::{
        NOTIFICATION_MUTE_CAPABILITY, PRESENCE_CAPABILITY, STANDING_WORK_CAPABILITY,
    };

    // A read and a write share the notification capability.
    assert_eq!(
        spec(&CommandCall::NotificationList).capability,
        Some(NOTIFICATION_MUTE_CAPABILITY)
    );
    assert_eq!(
        spec(&CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        })
        .capability,
        Some(NOTIFICATION_MUTE_CAPABILITY)
    );
    assert_eq!(
        spec(&CommandCall::PresenceReport {
            active: false,
            conversation: None,
        })
        .capability,
        Some(PRESENCE_CAPABILITY)
    );
    assert_eq!(
        spec(&CommandCall::StandingWorkList {
            bot: Some(Id::new()),
        })
        .capability,
        Some(STANDING_WORK_CAPABILITY)
    );
    assert_eq!(
        spec(&CommandCall::StandingWorkRun { work: Id::new() }).capability,
        Some(STANDING_WORK_CAPABILITY)
    );
    // An ungated command names no capability.
    assert_eq!(spec(&CommandCall::BotList).capability, None);
    assert_eq!(
        spec(&CommandCall::BotMove {
            bot: Id::new(),
            computer: Id::new(),
        })
        .capability,
        None
    );
}

#[test]
fn approval_exceptions_are_plain_writes_of_the_caller() {
    for command in [
        CommandCall::ApprovalExceptionAdd {
            effect: neha::record::RuleEffect::Ask,
            text: "ask first".to_owned(),
        },
        CommandCall::ApprovalExceptionRemove {
            id: "builtin:payments".to_owned(),
        },
        CommandCall::ApprovalExceptionToggle {
            id: "builtin:payments".to_owned(),
            enabled: false,
        },
    ] {
        let classified = spec(&command);
        assert_eq!(classified.access, Access::Write, "{command:?}");
        assert_eq!(
            classified.capability, None,
            "the command needs no extra protocol capability: {command:?}"
        );
    }
}

#[tokio::test]
async fn a_pending_legacy_import_refuses_a_write_but_keeps_reads() {
    let space = TestSpace::open().await;
    let acting = Id::new();
    let context = space.context();
    space.plane.secrets.mark_legacy_import_pending();

    let refused = admit_write_gate(&context, acting, true, false)
        .await
        .expect_err("a write is frozen");
    assert_eq!(refused.code(), ErrorCode::Unavailable);
    assert!(
        refused
            .to_string()
            .contains("legacy secret import is pending"),
        "{refused}"
    );
    assert!(
        admit_write_gate(&context, acting, false, false)
            .await
            .is_ok(),
        "a read stays available while the import is pending"
    );
}

#[tokio::test]
async fn an_inactive_member_is_refused_only_when_the_gate_checks_it() {
    let space = TestSpace::open().await;
    let acting = Id::new();
    let context = inactive_member_context(&space);

    let refused = admit_write_gate(&context, acting, true, true)
        .await
        .expect_err("the acting member is gone");
    assert_eq!(refused.code(), ErrorCode::Forbidden);
    assert!(
        refused
            .to_string()
            .contains("no longer a Member of this Space"),
        "{refused}"
    );
    // A caller that already proved the Member (or cannot, for a departure)
    // skips only this check.
    assert!(
        admit_write_gate(&context, acting, true, false)
            .await
            .is_ok(),
        "check_member=false owns the Membership check elsewhere"
    );
}
