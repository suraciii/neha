//! `space_list_members` and the Hosted `space_create_invitation` tool path.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::EventKind;
use neha::role::Role;
use neha_loop::tools::{CreateInvitationArguments, SpaceManagementCall};
use neha_space_api::directory::{
    DepartureImpact, SpaceDirectoryInvitation, SpaceDirectoryInvitationCreated,
    SpaceDirectoryMember,
};
use serde_json::{Value, json};

use super::super::fixtures::TestSpace;
use super::test_support::{primary_bot_fixture, run_log_for, seed_board};
use crate::config::DeploymentMode;
use crate::seam::{BoxFuture, SpaceDirectory, SpaceDirectoryError};

/// One invitation request the fake Host directory observed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct InviteRequest {
    space_id: String,
    subject: String,
    label: Option<String>,
    max_uses: u32,
    landing_kind: Option<String>,
    landing_id: Option<Id>,
    request_id: Option<String>,
}

/// A Mock Control Plane directory with an allow-list of admin subjects.
#[derive(Default)]
struct MockDirectory {
    state: Mutex<MockDirectoryState>,
}

#[derive(Default)]
struct MockDirectoryState {
    admin_subjects: HashSet<String>,
    requests: Vec<InviteRequest>,
    url: Option<String>,
}

impl MockDirectory {
    fn allow_admin(&self, subject: &str) {
        self.state
            .lock()
            .unwrap()
            .admin_subjects
            .insert(subject.to_owned());
    }

    fn requests(&self) -> Vec<InviteRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    fn revoke_admins(&self) {
        self.state.lock().unwrap().admin_subjects.clear();
    }
}

impl SpaceDirectory for MockDirectory {
    fn space_members<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryMember>, SpaceDirectoryError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn remove_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("unused")) })
    }

    fn remove_member<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _local_user_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn leave_impact<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<DepartureImpact, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("unused")) })
    }

    fn leave_space<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn invitations<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
    ) -> BoxFuture<'a, Result<Vec<SpaceDirectoryInvitation>, SpaceDirectoryError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    #[allow(clippy::too_many_arguments)]
    fn create_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _label: Option<&'a str>,
        _max_uses: u32,
        _recipient: Option<&'a str>,
        _landing_kind: Option<&'a str>,
        _landing_id: Option<Id>,
        _request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitationCreated, SpaceDirectoryError>> {
        Box::pin(async { Err(SpaceDirectoryError::not_found("unused")) })
    }

    #[allow(clippy::too_many_arguments)]
    fn create_invitation_for_subject<'a>(
        &'a self,
        space_id: &'a str,
        caller_subject: &'a str,
        label: Option<&'a str>,
        max_uses: u32,
        landing_kind: Option<&'a str>,
        landing_id: Option<Id>,
        request_id: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SpaceDirectoryInvitation, SpaceDirectoryError>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            if !state.admin_subjects.contains(caller_subject) {
                return Err(SpaceDirectoryError::forbidden(
                    "only the Space Owner or an Admin invites",
                ));
            }
            state.requests.push(InviteRequest {
                space_id: space_id.to_owned(),
                subject: caller_subject.to_owned(),
                label: label.map(str::to_owned),
                max_uses,
                landing_kind: landing_kind.map(str::to_owned),
                landing_id,
                request_id: request_id.map(str::to_owned),
            });
            Ok(SpaceDirectoryInvitation {
                id: Id::new(),
                created_at: 0,
                expires_at: 1_800_000_000_000_000,
                status: "pending".to_owned(),
                label: label.map(str::to_owned),
                max_uses,
                use_count: 0,
                kind: "link".to_owned(),
                recipient: None,
                landing_kind: landing_kind.map(str::to_owned),
                landing_id,
                landing_title: None,
                can_manage: true,
            })
        })
    }

    fn invitation_url_for_subject<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_subject: &'a str,
        _invitation_id: Id,
    ) -> BoxFuture<'a, Result<String, SpaceDirectoryError>> {
        Box::pin(async move {
            self.state
                .lock()
                .unwrap()
                .url
                .clone()
                .ok_or_else(|| SpaceDirectoryError::not_found("no link"))
        })
    }

    fn revoke_invitation<'a>(
        &'a self,
        _space_id: &'a str,
        _caller_session: Id,
        _invitation_id: Id,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn sync_record_directory<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> BoxFuture<'a, Result<(), SpaceDirectoryError>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn space_list_members_is_bounded_sorted_and_never_names_private_fields() {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let (owner, bot, chat, run, _members) =
        primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    // Seed more Members than the answer bound, with ties in display name.
    {
        let mut state = space.plane.state.write().unwrap();
        for index in 0..205 {
            let id = Id::new();
            state.users.insert(
                id,
                neha_record::state::UserView {
                    id,
                    display_name: format!("Member {:03}", 204 - index),
                    role: if index % 2 == 0 {
                        Role::Member
                    } else {
                        Role::Admin
                    },
                    authenticator: true,
                },
            );
        }
        let tie = Id::new();
        state.users.insert(
            tie,
            neha_record::state::UserView {
                id: tie,
                display_name: "Member 000".to_owned(),
                role: Role::Owner,
                authenticator: false,
            },
        );
    }
    let log = run_log_for(&space, (owner, bot, chat, run));
    let answer = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::ListMembers,
    )
    .await
    .expect("list members is a read");
    let members = answer["members"].as_array().expect("members array");
    assert_eq!(members.len(), 200, "the answer is bounded to 200 members");
    let mut previous: Option<(String, Id)> = None;
    for member in members {
        let object = member.as_object().unwrap();
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["display_name", "id", "role"]);
        let name = member["display_name"].as_str().unwrap().to_owned();
        let id: Id = serde_json::from_value(member["id"].clone()).unwrap();
        assert!(member["role"].as_str().is_some());
        if let Some(previous) = &previous {
            assert!(
                (previous.0.as_str(), previous.1) <= (name.as_str(), id),
                "members sort by display name then id"
            );
        }
        previous = Some((name, id));
    }
    let text = serde_json::to_string(&answer).unwrap();
    for forbidden in [
        "email",
        "username",
        "password",
        "authenticator",
        "device",
        "operator",
    ] {
        assert!(!text.contains(forbidden), "{forbidden} leaked: {text}");
    }
}

#[tokio::test]
async fn space_create_invitation_refuses_a_local_space_before_any_directory_call() {
    let directory = Arc::new(MockDirectory::default());
    let space = TestSpace::builder()
        .deployment(DeploymentMode::Local)
        .directory(directory.clone())
        .open()
        .await;
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, Id::new(), "Ada", true, &[]).await;
    let log = run_log_for(&space, (owner, bot, chat, run));
    let action = Id::new();
    let error = crate::commands::management::tool(
        &space.plane,
        &log,
        action,
        SpaceManagementCall::CreateInvitation(CreateInvitationArguments {
            landing_kind: None,
            landing_id: None,
            label: None,
            max_uses: None,
        }),
    )
    .await
    .expect_err("a Local Space cannot create invitation links");
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(error.message().contains("Hosted"), "{}", error.message());
    assert!(directory.requests().is_empty());
    assert!(log.cards.lock().unwrap().is_empty());
}

#[tokio::test]
async fn space_create_invitation_returns_secret_free_metadata_and_stages_the_card() {
    let directory = Arc::new(MockDirectory::default());
    let space = TestSpace::builder()
        .deployment(DeploymentMode::Standalone)
        .directory(directory.clone())
        .open()
        .await;
    let owner_account = space
        .plane
        .identity
        .create_delegated_account(
            crate::seam::DELEGATED_ISSUER,
            "owner-subject",
            "Ada",
            Role::Owner,
        )
        .await
        .unwrap();
    let owner = owner_account.id;
    let (owner, bot, chat, run, members) =
        primary_bot_fixture(&space, owner, "Ada", true, &[("Grace", false)]).await;
    let other = members[0];
    let board = seed_board(&space, owner, "Launch Board", &[]).await;
    let other_board = seed_board(&space, other, "Other Board", &[(owner, "post")]).await;
    directory.allow_admin("owner-subject");
    let log = run_log_for(&space, (owner, bot, chat, run));

    // A landing target the acting admin does not manage is refused.
    let unmanaged = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::CreateInvitation(CreateInvitationArguments {
            landing_kind: Some("board".to_owned()),
            landing_id: Some(other_board),
            label: None,
            max_uses: None,
        }),
    )
    .await
    .expect_err("an unmanaged landing Board is refused");
    assert_eq!(unmanaged.code(), neha::error::ErrorCode::Forbidden);
    assert!(directory.requests().is_empty());
    assert!(log.cards.lock().unwrap().is_empty());

    let action = Id::new();
    let answer = crate::commands::management::tool(
        &space.plane,
        &log,
        action,
        SpaceManagementCall::CreateInvitation(CreateInvitationArguments {
            landing_kind: Some("board".to_owned()),
            landing_id: Some(board),
            label: Some(" For Li ".to_owned()),
            max_uses: Some(2),
        }),
    )
    .await
    .expect("the admin creates one invitation");
    let requests = directory.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].subject, "owner-subject");
    assert_eq!(requests[0].label.as_deref(), Some("For Li"));
    assert_eq!(requests[0].max_uses, 2);
    assert_eq!(requests[0].landing_kind.as_deref(), Some("board"));
    assert_eq!(requests[0].landing_id, Some(board));
    assert_eq!(requests[0].request_id, Some(format!("tool:{action}")));
    assert!(!requests[0].space_id.is_empty());

    let mut keys: Vec<&str> = answer
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "expires_at",
            "invitation_id",
            "landing_kind",
            "landing_title",
            "max_uses",
            "status"
        ]
    );
    assert_eq!(answer["status"], "pending");
    assert_eq!(answer["landing_kind"], "board");
    assert_eq!(answer["landing_title"], "Launch Board");
    assert_eq!(answer["max_uses"], 2);
    let text = answer.to_string();
    assert!(!text.contains("http"), "{text}");
    assert!(!text.contains("token"), "{text}");
    assert!(!text.contains("owner-subject"), "{text}");

    {
        let cards = log.cards.lock().unwrap();
        let drafts = cards.get(&action).expect("the invitation card is staged");
        assert_eq!(drafts.len(), 1);
        let draft = &drafts[0];
        assert_eq!(draft.kind, EventKind::MessageAdded);
        assert_eq!(draft.data["card"]["kind"], "invitation");
        let input = &draft.data["card"]["input"];
        assert_eq!(input["invitation_id"], answer["invitation_id"]);
        assert_eq!(input["created_by"], json!(owner));
        assert_eq!(input["landing_kind"], "board");
        assert_eq!(input["landing_id"], json!(board));
        assert_eq!(input["landing_title"], "Launch Board");
        assert_eq!(input["label"], "For Li");
        assert_eq!(input["max_uses"], 2);
        assert_eq!(input["expires_at"], 1_800_000_000_000_000_i64);
        let card_text = draft.data.to_string();
        assert!(!card_text.contains("http"), "{card_text}");
        assert!(!card_text.contains("token"), "{card_text}");
        let card: neha::record::CardData =
            serde_json::from_value(draft.data["card"].clone()).unwrap();
        assert!(card.validate().is_ok());
    }

    // The Host directory's refusal (not an Admin) surfaces and stages nothing.
    directory.revoke_admins();
    let refused_action = Id::new();
    let refused = crate::commands::management::tool(
        &space.plane,
        &log,
        refused_action,
        SpaceManagementCall::CreateInvitation(CreateInvitationArguments {
            landing_kind: None,
            landing_id: None,
            label: None,
            max_uses: None,
        }),
    )
    .await
    .expect_err("a directory refusal is returned");
    assert_eq!(refused.code(), neha::error::ErrorCode::Forbidden);
    assert!(!log.cards.lock().unwrap().contains_key(&refused_action));
}

#[test]
fn invitation_card_fields_never_accept_a_token_or_url() {
    let value: Value = json!({
        "invitation_id": Id::new(),
        "created_by": Id::new(),
        "max_uses": 1,
        "expires_at": 0,
    });
    let card = neha::record::CardData {
        kind: "invitation".to_owned(),
        file: None,
        input: Some(value.clone()),
        result: None,
        csp: None,
        server: None,
        permissions: None,
        question: None,
    };
    assert!(card.validate().is_ok());
    let mut with_url = value.clone();
    with_url["url"] = json!("https://neha.example/space-invite#secret");
    let mut card = card;
    card.input = Some(with_url);
    assert!(card.validate().is_err());
}
