//! Approval-exception commands: validation, limits, user isolation, the
//! built-in payment rule, and command replay.

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{
    Author, BUILTIN_PAYMENTS_EXCEPTION_ID, EventDraft, EventKind,
    MAX_APPROVAL_EXCEPTION_TEXT_CHARS, MAX_APPROVAL_EXCEPTIONS, RuleEffect,
};
use neha::surface::CommandCall;
use serde_json::{Value, json};

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use crate::identity::{Account, Session};

fn session() -> Session {
    Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

struct Fixture {
    space: TestSpace,
    owner: Account,
    member: Account,
}

async fn fixture() -> Fixture {
    let space = TestSpace::open().await;
    let owner = account(true);
    let member = account(false);
    let drafts = [(&owner, "Ada", true), (&member, "Eve", false)]
        .into_iter()
        .map(|(caller, name, admin)| {
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(caller.id),
                json!({"display_name": name, "is_admin": admin}),
            )
        })
        .collect();
    space
        .record(Id::new(), "approval-exception-users", drafts, json!({}))
        .await;
    Fixture {
        space,
        owner,
        member,
    }
}

impl Fixture {
    async fn run(&self, caller: &Account, command: CommandCall) -> Result<Outcome, ApiError> {
        execute(
            &self.space.context(),
            caller,
            &session(),
            Id::new(),
            command,
        )
        .await
    }

    async fn replay(
        &self,
        caller: &Account,
        command_id: Id,
        command: CommandCall,
    ) -> Result<Outcome, ApiError> {
        execute(
            &self.space.context(),
            caller,
            &session(),
            command_id,
            command,
        )
        .await
    }

    async fn preferences(&self, caller: &Account) -> Vec<Value> {
        self.run(caller, CommandCall::PreferenceList)
            .await
            .expect("preference_list answers")
            .result["approval_exceptions"]
            .as_array()
            .cloned()
            .expect("the preference answer lists approval exceptions")
    }

    async fn list(&self, caller: &Account) -> Vec<Value> {
        // Every mutation returns the effective list; read it from the shared
        // state through the same projection the command uses.
        let views = self
            .space
            .state
            .read()
            .expect("the Space state")
            .approval_exceptions_of(caller.id);
        views
            .into_iter()
            .map(|view| serde_json::to_value(view).expect("a view serializes"))
            .collect()
    }
}

fn custom_id(outcome: &Outcome) -> String {
    outcome.result["approval_exceptions"]
        .as_array()
        .expect("the result lists exceptions")
        .iter()
        .find(|view| view["id"] != json!(BUILTIN_PAYMENTS_EXCEPTION_ID))
        .and_then(|view| view["id"].as_str())
        .expect("the added custom exception is listed")
        .to_owned()
}

#[tokio::test]
async fn approval_exceptions_add_remove_toggle_and_replay() {
    let fixture = fixture().await;

    // The built-in payment rule is on by default and appears in preferences.
    let preferences = fixture.preferences(&fixture.owner).await;
    assert_eq!(
        preferences,
        vec![json!({
            "id": BUILTIN_PAYMENTS_EXCEPTION_ID,
            "effect": "ask",
            "text": "",
            "enabled": true,
            "created_at": 0,
        })],
        "an untouched User sees only the built-in rule"
    );

    // A command result names only the declared answer, never the internal
    // replay owner.
    let command_id = Id::new();
    let add_command = CommandCall::ApprovalExceptionAdd {
        effect: RuleEffect::Ask,
        text: "  ask before sending invoices  ".to_owned(),
    };
    let added = fixture
        .replay(&fixture.owner, command_id, add_command.clone())
        .await
        .expect("the exception is added");
    assert!(added.result.get("user").is_none(), "{:?}", added.result);
    let id = custom_id(&added);
    let views = added.result["approval_exceptions"]
        .as_array()
        .expect("the result lists exceptions");
    assert_eq!(views.len(), 2);
    assert_eq!(views[1]["id"], json!(id));
    assert_eq!(views[1]["effect"], json!("ask"));
    assert_eq!(views[1]["text"], json!("ask before sending invoices"));
    assert_eq!(views[1]["enabled"], json!(true));

    // Repeating the same command id answers the recorded result and writes
    // no second rule.
    let replayed = fixture
        .replay(&fixture.owner, command_id, add_command.clone())
        .await
        .expect("the recorded command replays");
    assert_eq!(replayed.result, added.result);
    assert!(replayed.events.is_empty(), "a replay writes no event");
    assert_eq!(fixture.list(&fixture.owner).await.len(), 2);
    assert_eq!(
        refused(
            fixture
                .replay(&fixture.member, command_id, add_command,)
                .await
        )
        .code(),
        ErrorCode::Forbidden,
        "another User cannot replay the owner's recorded command"
    );

    // Another User cannot see, remove, or toggle the owner's rule.
    let member_preferences = fixture.preferences(&fixture.member).await;
    assert_eq!(
        member_preferences.len(),
        1,
        "another User sees only their own built-in rule"
    );
    let removal = CommandCall::ApprovalExceptionRemove { id: id.clone() };
    assert_eq!(
        refused(fixture.run(&fixture.member, removal.clone()).await).code(),
        ErrorCode::InvalidArgument
    );
    let toggle = CommandCall::ApprovalExceptionToggle {
        id: id.clone(),
        enabled: false,
    };
    assert_eq!(
        refused(fixture.run(&fixture.member, toggle).await).code(),
        ErrorCode::InvalidArgument
    );
    assert_eq!(fixture.list(&fixture.owner).await.len(), 2);

    // Turning the custom rule off keeps it listed with enabled=false.
    let toggle_id = Id::new();
    let toggle_command = CommandCall::ApprovalExceptionToggle {
        id: id.clone(),
        enabled: false,
    };
    let off = fixture
        .replay(&fixture.owner, toggle_id, toggle_command.clone())
        .await
        .expect("the custom rule toggles");
    assert_eq!(
        off.result["approval_exceptions"][1]["enabled"],
        json!(false)
    );
    let replayed_toggle = fixture
        .replay(&fixture.owner, toggle_id, toggle_command)
        .await
        .expect("the toggle replays");
    assert_eq!(replayed_toggle.result, off.result);
    assert!(replayed_toggle.events.is_empty());
    let on = fixture
        .run(
            &fixture.owner,
            CommandCall::ApprovalExceptionToggle {
                id: id.clone(),
                enabled: true,
            },
        )
        .await
        .expect("the custom rule toggles back on");
    assert_eq!(on.result["approval_exceptions"][1]["enabled"], json!(true));

    // Removal drops the stored row and replays its recorded answer.
    let remove_id = Id::new();
    let remove_command = CommandCall::ApprovalExceptionRemove { id: id.clone() };
    let removed = fixture
        .replay(&fixture.owner, remove_id, remove_command.clone())
        .await
        .expect("the rule is removed");
    assert_eq!(
        removed.result["approval_exceptions"],
        json!([{
            "id": BUILTIN_PAYMENTS_EXCEPTION_ID,
            "effect": "ask",
            "text": "",
            "enabled": true,
            "created_at": 0,
        }])
    );
    let replayed_remove = fixture
        .replay(&fixture.owner, remove_id, remove_command)
        .await
        .expect("the removal replays");
    assert_eq!(replayed_remove.result, removed.result);
    assert_eq!(fixture.list(&fixture.owner).await.len(), 1);

    // Removing an unknown identifier errors.
    assert_eq!(
        refused(
            fixture
                .run(
                    &fixture.owner,
                    CommandCall::ApprovalExceptionRemove { id: id.clone() },
                )
                .await
        )
        .code(),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        refused(
            fixture
                .run(
                    &fixture.owner,
                    CommandCall::ApprovalExceptionToggle {
                        id: "no-such-id".to_owned(),
                        enabled: false,
                    },
                )
                .await
        )
        .code(),
        ErrorCode::InvalidArgument
    );
}

#[tokio::test]
async fn builtin_payments_exception_switches_off_reopens_and_restores() {
    let fixture = fixture().await;

    // Off: the effective list reports the built-in rule disabled.
    let off = fixture
        .run(
            &fixture.owner,
            CommandCall::ApprovalExceptionToggle {
                id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
                enabled: false,
            },
        )
        .await
        .expect("payments can be turned off");
    assert_eq!(
        off.result["approval_exceptions"],
        json!([{
            "id": BUILTIN_PAYMENTS_EXCEPTION_ID,
            "effect": "ask",
            "text": "",
            "enabled": false,
            "created_at": 0,
        }])
    );
    assert_eq!(
        fixture.preferences(&fixture.owner).await[0]["enabled"],
        json!(false)
    );
    {
        let state = fixture.space.state.read().unwrap();
        assert!(
            state
                .approval_exception_row(fixture.owner.id, BUILTIN_PAYMENTS_EXCEPTION_ID)
                .is_some()
        );
    }
    // The other User's built-in rule stays on.
    assert_eq!(
        fixture.preferences(&fixture.member).await[0]["enabled"],
        json!(true)
    );

    // On again: the stored override row is gone.
    let on = fixture
        .run(
            &fixture.owner,
            CommandCall::ApprovalExceptionToggle {
                id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
                enabled: true,
            },
        )
        .await
        .expect("payments can be turned back on");
    assert_eq!(on.result["approval_exceptions"][0]["enabled"], json!(true));
    {
        let state = fixture.space.state.read().unwrap();
        assert!(
            state
                .approval_exception_row(fixture.owner.id, BUILTIN_PAYMENTS_EXCEPTION_ID)
                .is_none()
        );
    }

    // Removing the default enabled built-in rule has no stored row to delete.
    assert_eq!(
        refused(
            fixture
                .run(
                    &fixture.owner,
                    CommandCall::ApprovalExceptionRemove {
                        id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
                    },
                )
                .await
        )
        .code(),
        ErrorCode::InvalidArgument
    );

    // Turning it off and removing the stored override restores the default.
    fixture
        .run(
            &fixture.owner,
            CommandCall::ApprovalExceptionToggle {
                id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
                enabled: false,
            },
        )
        .await
        .expect("payments can be turned off again");
    let restored = fixture
        .run(
            &fixture.owner,
            CommandCall::ApprovalExceptionRemove {
                id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
            },
        )
        .await
        .expect("removing the stored override restores the default");
    assert_eq!(
        restored.result["approval_exceptions"][0]["enabled"],
        json!(true)
    );
    assert_eq!(
        fixture.preferences(&fixture.owner).await[0]["enabled"],
        json!(true)
    );
}

#[tokio::test]
async fn approval_exception_add_enforces_trim_unicode_and_custom_limit() {
    let fixture = fixture().await;

    for blank in ["", "   ", "\t\n"] {
        assert_eq!(
            refused(
                fixture
                    .run(
                        &fixture.owner,
                        CommandCall::ApprovalExceptionAdd {
                            effect: RuleEffect::Allow,
                            text: blank.to_owned(),
                        },
                    )
                    .await
            )
            .code(),
            ErrorCode::InvalidArgument
        );
    }

    // The bound counts Unicode characters, not UTF-8 bytes.
    let longest = "付".repeat(MAX_APPROVAL_EXCEPTION_TEXT_CHARS);
    let accepted = fixture
        .run(
            &fixture.owner,
            CommandCall::ApprovalExceptionAdd {
                effect: RuleEffect::Allow,
                text: longest.clone(),
            },
        )
        .await
        .expect("200 characters fit");
    let views = accepted.result["approval_exceptions"].as_array().unwrap();
    assert_eq!(views[1]["text"], json!(longest));
    assert_eq!(
        refused(
            fixture
                .run(
                    &fixture.owner,
                    CommandCall::ApprovalExceptionAdd {
                        effect: RuleEffect::Allow,
                        text: "付".repeat(MAX_APPROVAL_EXCEPTION_TEXT_CHARS + 1),
                    },
                )
                .await
        )
        .code(),
        ErrorCode::InvalidArgument
    );

    // Fill the remaining custom slots. The built-in payment rule does not
    // count toward the limit.
    for index in 1..MAX_APPROVAL_EXCEPTIONS {
        fixture
            .run(
                &fixture.owner,
                CommandCall::ApprovalExceptionAdd {
                    effect: RuleEffect::Ask,
                    text: format!("rule {index}"),
                },
            )
            .await
            .expect("a custom slot remains");
    }
    {
        let state = fixture.space.state.read().unwrap();
        assert_eq!(
            state.custom_approval_exception_count(fixture.owner.id),
            MAX_APPROVAL_EXCEPTIONS
        );
    }
    assert_eq!(
        refused(
            fixture
                .run(
                    &fixture.owner,
                    CommandCall::ApprovalExceptionAdd {
                        effect: RuleEffect::Ask,
                        text: "one too many".to_owned(),
                    },
                )
                .await
        )
        .code(),
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        fixture.list(&fixture.owner).await.len(),
        MAX_APPROVAL_EXCEPTIONS + 1,
        "the built-in rule plus twenty custom rules"
    );
}
