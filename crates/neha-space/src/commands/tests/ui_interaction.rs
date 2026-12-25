//! Which commands mark a Run as interacted with in a Neha client.

use super::super::*;
use super::test_support::*;
use neha::surface::MessageSend;

fn outcome(result: serde_json::Value, events: Vec<Event>) -> Outcome {
    Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events,
    }
}

fn steered(run: Id, message: Id) -> Event {
    event(
        EventKind::RunSteered,
        Author::User(Id::new()),
        None,
        json!({"run": run, "message": message}),
        1,
    )
}

#[test]
fn a_voluntary_answer_or_send_marks_ui_interaction_and_a_vault_detour_does_not() {
    let approval = Id::new();
    let question = Id::new();
    let request = Id::new();
    assert_eq!(
        ui_interaction_kind(&CommandCall::ApprovalDecide {
            approval,
            allow: true,
            lasting: false,
            outgoing_draft: None,
        }),
        UiInteractionKind::Decision
    );
    assert_eq!(
        ui_interaction_kind(&CommandCall::QuestionDecide {
            question,
            decision: neha::record::QuestionAnswer::Skipped,
        }),
        UiInteractionKind::Decision
    );
    assert_eq!(
        ui_interaction_kind(&CommandCall::MessageSend(MessageSend {
            chat: Id::new(),
            text: "steer".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        })),
        UiInteractionKind::Send
    );
    // Filling a credential is a forced detour, not the User coming back to
    // the client on their own: the result still has to reach the phone.
    for command in [
        CommandCall::VaultSubmit {
            request,
            value: "sk-test".to_owned().into(),
        },
        CommandCall::VaultDecline { request },
        CommandCall::VaultReplace {
            entry: Id::new(),
            value: None,
            secrets: None,
        },
    ] {
        assert_eq!(
            ui_interaction_kind(&command),
            UiInteractionKind::Other,
            "{command:?} leaves the takeover markers alone"
        );
    }
}

#[test]
fn a_decision_names_its_run_and_a_send_names_the_runs_it_steered() {
    let run = Id::new();
    let decided = outcome(json!({"approval": Id::new(), "run": run}), Vec::new());
    assert_eq!(
        ui_interaction_runs(UiInteractionKind::Decision, &decided),
        vec![run]
    );
    assert!(
        ui_interaction_runs(UiInteractionKind::Decision, &outcome(json!({}), Vec::new()))
            .is_empty(),
        "a result that names no Run takes nothing over"
    );
    assert!(
        ui_interaction_runs(UiInteractionKind::Other, &decided).is_empty(),
        "a Vault answer never marks a Run, whatever its result names"
    );

    let steered_run = Id::new();
    let sent = outcome(
        json!({"message": Id::new()}),
        vec![
            steered(steered_run, Id::new()),
            steered(run, Id::new()),
            event(
                EventKind::MessageAdded,
                Author::User(Id::new()),
                None,
                json!({"message": Id::new(), "chat": Id::new(), "text": "hi"}),
                2,
            ),
        ],
    );
    assert_eq!(
        ui_interaction_runs(UiInteractionKind::Send, &sent),
        vec![steered_run, run],
        "a send marks every Run it steered, and only those"
    );
    assert!(
        ui_interaction_runs(
            UiInteractionKind::Send,
            &outcome(json!({}), vec![steered(Id::new(), Id::new())]),
        )
        .len()
            == 1
    );
}
