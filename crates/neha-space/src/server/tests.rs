use super::{counter_moved, settle_passkey};
use crate::identity::IdentityError;
use webauthn_authenticator_rs::AuthenticatorBackend;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_rs::prelude::{AuthenticationResult, Passkey, Url, Uuid, WebauthnBuilder};

#[test]
fn only_a_counter_that_can_settle_the_record_is_accepted() {
    // A synced passkey reports zero for its whole life.
    assert!(counter_moved(0, 0));
    // The first assertion that moves a counter is a jump from zero.
    assert!(counter_moved(0, 1));
    assert!(counter_moved(4, 5));
    // An equal or lower counter is a replay or a clone.
    assert!(!counter_moved(4, 4));
    assert!(!counter_moved(4, 3));
    assert!(!counter_moved(4, 0));
}

/// Registers one credential with a software authenticator and answers the
/// passkey the record would hold.
fn registered() -> Passkey {
    let origin = Url::parse("https://chat.example.org").unwrap();
    let webauthn = WebauthnBuilder::new("chat.example.org", &origin)
        .unwrap()
        .build()
        .unwrap();
    let (options, state) = webauthn
        .start_passkey_registration(Uuid::new_v4(), "Ada", "Ada", None)
        .unwrap();
    let mut authenticator = SoftPasskey::new(true);
    let credential = authenticator
        .perform_register(origin, options.public_key, 60_000)
        .unwrap();

    webauthn
        .finish_passkey_registration(&credential, &state)
        .unwrap()
}

/// A verified assertion, spelled the way the library reports one.
fn assertion(passkey: &Passkey, counter: u32, backup_state: bool) -> AuthenticationResult {
    use base64::Engine as _;

    serde_json::from_value(serde_json::json!({
        "cred_id": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(passkey.cred_id()),
        "needs_update": true,
        "user_verified": true,
        "backup_state": backup_state,
        // A credential cannot be backed up without being eligible; a
        // synced passkey reports both.
        "backup_eligible": backup_state,
        "counter": counter,
        "extensions": {},
    }))
    .unwrap()
}

#[test]
fn a_zero_counter_sign_in_keeps_the_backup_state_it_reports() {
    let passkey = registered();
    let stored = serde_json::to_string(&passkey).unwrap();

    // A synced passkey reports no counter, and this assertion says the
    // credential is now backed up: the record has to change even though
    // the counter never will.
    let settled = settle_passkey(&stored, &assertion(&passkey, 0, true))
        .unwrap()
        .expect("a backup-state change is stored");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&settled).unwrap()["cred"]["backup_state"],
        true
    );

    // The same assertion against an unchanged record keeps what it holds.
    assert!(
        settle_passkey(&stored, &assertion(&passkey, 0, false))
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_counter_that_moved_is_kept_and_a_replay_is_refused() {
    let passkey = registered();
    let stored = serde_json::to_string(&passkey).unwrap();
    let advanced = settle_passkey(&stored, &assertion(&passkey, 3, false))
        .unwrap()
        .expect("a counter that moved is stored");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&advanced).unwrap()["cred"]["counter"],
        3
    );
    // The same assertion cannot settle the record twice.
    assert!(matches!(
        settle_passkey(&advanced, &assertion(&passkey, 3, false)),
        Err(IdentityError::PasskeyReplayed)
    ));
    // Another credential's id admits nothing.
    let other = registered();
    assert!(matches!(
        settle_passkey(&stored, &assertion(&other, 4, false)),
        Err(IdentityError::PasskeyMissing)
    ));
}

use neha::id::Id;
use neha::surface::{ClientFrame, CommandCall};

use crate::computer_link::AccessCapabilities;

/// An event as the record would hold it.
fn event(
    kind: neha::record::EventKind,
    author: neha::record::Author,
    acting: Option<Id>,
    data: serde_json::Value,
) -> neha::record::Event {
    neha::record::Event {
        seq: neha::seq::Seq::ZERO,
        kind,
        version: 1,
        at: neha::time::Timestamp::UNIX_EPOCH,
        author,
        acting,
        command: None,
        data,
    }
}

/// The stream a reader sees follows the access the projection holds now:
/// a revoked Chat and the owner's machine access leave it, while a sharing
/// change stays every User's.
#[test]
fn a_revoked_reader_reads_no_chat_or_run_access() {
    use neha::record::{Author, EventKind};
    use std::collections::HashSet;

    let account = Id::new();
    let owner = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = event(
        EventKind::MessageAdded,
        Author::Bot(bot),
        Some(account),
        serde_json::json!({"message": Id::new(), "chat": chat, "text": "hi"}),
    );
    let allowed = super::Visibility {
        administers: false,
        usable_bots: HashSet::from([bot]),
        readable_chats: HashSet::from([chat]),
        readable_runs: HashSet::new(),
        readable_pages: HashSet::new(),
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(super::visible_to(account, &message, &allowed));

    let revoked = super::Visibility {
        administers: false,
        usable_bots: HashSet::new(),
        readable_chats: HashSet::new(),
        readable_runs: HashSet::new(),
        readable_pages: HashSet::new(),
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(
        !super::visible_to(account, &message, &revoked),
        "a revoked Chat's messages leave the reader's stream"
    );

    // A Run's reply names work in a Chat; the reader follows it only while
    // that Chat is readable, even though the event names the Run and it
    // acts for the reader.
    let run = Id::new();
    let reply = event(
        EventKind::RunReply,
        Author::Bot(bot),
        Some(account),
        serde_json::json!({"run": run, "content": "the owner's private file says hi", "calls": []}),
    );
    let mut run_readable = super::Visibility {
        administers: false,
        usable_bots: HashSet::from([bot]),
        readable_chats: HashSet::from([chat]),
        readable_runs: HashSet::from([run]),
        readable_pages: HashSet::new(),
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(super::visible_to(account, &reply, &run_readable));
    run_readable.readable_runs.clear();
    assert!(!super::visible_to(account, &reply, &run_readable));

    // The file access a run pinned is the Computer's, not a User's, event.
    let access = event(
        EventKind::RunAccess,
        Author::Bot(bot),
        Some(account),
        serde_json::json!({"run": Id::new(), "full_access": true, "grants": ["/data"], "cwd_writable": false}),
    );
    assert!(!super::visible_to(account, &access, &allowed));

    // A sharing change is every User's, so a revoked User drops the Bot.
    let changed = event(
        EventKind::BotAccessChanged,
        Author::User(owner),
        None,
        serde_json::json!({"bot": bot, "access": {"kind": "owner_only"}}),
    );
    assert!(super::visible_to(account, &changed, &revoked));
}

#[test]
fn a_deleted_board_notifies_its_owner_and_attached_group_readers() {
    use neha::record::{Author, EventKind};
    use std::collections::HashSet;

    let owner = Id::new();
    let reader = Id::new();
    let outsider = Id::new();
    let group = Id::new();
    let board = Id::new();
    let deleted = event(
        EventKind::BoardDeleted,
        Author::User(owner),
        None,
        serde_json::json!({"board": board, "owner": owner, "groups": [group]}),
    );
    let reader_view = super::Visibility {
        readable_groups: HashSet::from([group]),
        readable_chats_known: true,
        ..Default::default()
    };
    let outsider_view = super::Visibility {
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(super::visible_to(owner, &deleted, &outsider_view));
    assert!(super::visible_to(reader, &deleted, &reader_view));
    assert!(!super::visible_to(outsider, &deleted, &outsider_view));
    let two_groups = event(
        EventKind::BoardDeleted,
        Author::User(owner),
        None,
        serde_json::json!({
            "board": board,
            "owner": owner,
            "groups": [group, Id::new()],
        }),
    );
    let projected = super::event_for_account(reader, two_groups, &reader_view, &HashSet::new())
        .expect("an attached Group reader receives the deletion");
    assert!(projected.data.get("owner").is_none());
    assert!(projected.data.get("groups").is_none());

    let legacy = event(
        EventKind::BoardDeleted,
        Author::User(owner),
        None,
        serde_json::json!({"board": board}),
    );
    assert!(super::visible_to(owner, &legacy, &outsider_view));
    assert!(!super::visible_to(outsider, &legacy, &outsider_view));
}

#[test]
fn a_group_spectator_reads_question_results_but_not_run_details() {
    use neha::record::{Author, EventKind};
    use std::collections::{HashMap, HashSet};

    let account = Id::new();
    let owner = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let run = Id::new();
    let view = super::Visibility {
        readable_groups: HashSet::from([group]),
        known_groups: HashSet::from([group]),
        run_conversations: HashMap::from([(run, group)]),
        readable_chats_known: true,
        ..Default::default()
    };
    for kind in [EventKind::QuestionDecided, EventKind::QuestionExpired] {
        let event = event(
            kind,
            Author::Bot(bot),
            Some(owner),
            serde_json::json!({"question": Id::new(), "run": run}),
        );
        assert!(super::visible_to(account, &event, &view), "{kind:?}");
    }
    let decided = event(
        EventKind::QuestionDecided,
        Author::Bot(bot),
        Some(owner),
        serde_json::json!({"question": Id::new(), "run": run}),
    );
    assert!(
        !super::visible_to(
            account,
            &decided,
            &super::Visibility {
                readable_chats_known: true,
                ..Default::default()
            },
        ),
        "a missing conversation mapping never exposes a Question answer"
    );
    assert!(
        !super::visible_to(
            account,
            &decided,
            &super::Visibility {
                run_conversations: HashMap::from([(run, group)]),
                known_groups: HashSet::from([group]),
                readable_chats_known: true,
                ..Default::default()
            },
        ),
        "a non-member never exposes a Question answer"
    );
    let reply = event(
        EventKind::RunReply,
        Author::Bot(bot),
        Some(owner),
        serde_json::json!({"run": run, "content": "private", "calls": []}),
    );
    assert!(!super::visible_to(account, &reply, &view));
}

#[test]
fn a_group_approval_projection_keeps_identity_and_hides_action_details() {
    use neha::record::{Author, EventKind};
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    let actor = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let approval = Id::new();
    let requested = event(
        EventKind::ApprovalRequested,
        Author::Bot(bot),
        Some(actor),
        serde_json::json!({
            "approval": approval,
            "run": Id::new(),
            "bot": bot,
            "chat": group,
            "acting": actor,
            "computer": Id::new(),
            "action": Id::new(),
            "tool": "shell",
            "arguments": {"command": "printf private-token"},
            "summary": "shell: printf private-token",
            "cwd": "/private",
            "cautions": [],
        }),
    );
    let view = super::Visibility {
        readable_groups: HashSet::from([group]),
        posting_groups: HashSet::from([group]),
        known_groups: HashSet::from([group]),
        approval_conversations: HashMap::from([(approval, group)]),
        run_conversations: HashMap::from([(Id::new(), group)]),
        readable_chats_known: true,
        ..Default::default()
    };
    let capabilities = HashSet::new();
    let audience = super::event_for_account(member, requested.clone(), &view, &capabilities)
        .expect("a Group member reads the Approval projection");
    assert_eq!(audience.data["approval"], json!(approval));
    assert_eq!(audience.data["conversation"], json!(group));
    assert_eq!(audience.data["waiting_on"], json!(actor));
    assert_eq!(audience.data["can_answer"], true);
    assert_eq!(
        audience.data["arguments"]["command"],
        "printf private-token"
    );
    assert_eq!(audience.data["summary"], "shell: printf private-token");
    assert_eq!(audience.data["cwd"], "/private");
    assert!(audience.data.get("computer").is_some());
    assert!(audience.data.get("action").is_some());

    let read_only = super::Visibility {
        posting_groups: HashSet::new(),
        ..view.clone()
    };
    let audience = super::event_for_account(member, requested.clone(), &read_only, &capabilities)
        .expect("a Read-only Group reader sees the Approval");
    assert_eq!(audience.data["can_answer"], false);
    assert_eq!(
        audience.data["arguments"]["command"],
        "printf private-token"
    );

    let actor_view = super::event_for_account(actor, requested, &view, &capabilities)
        .expect("the Acting User reads the complete Approval");
    assert_eq!(
        actor_view.data["arguments"]["command"],
        "printf private-token"
    );

    let decided = event(
        EventKind::ApprovalDecided,
        Author::User(actor),
        Some(actor),
        serde_json::json!({"approval": approval, "run": Id::new(), "allow": true, "lasting": false, "user": actor}),
    );
    let audience = super::event_for_account(member, decided, &view, &capabilities)
        .expect("a Group member reads the decision projection");
    assert_eq!(audience.data["approval"], json!(approval));
    assert_eq!(audience.data["decided"], true);
    assert!(audience.data.get("run").is_none());

    let run = Id::new();
    let finished = event(
        EventKind::RunFinished,
        Author::Bot(bot),
        Some(actor),
        serde_json::json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
    );
    let mut run_view = view.clone();
    run_view.run_conversations.insert(run, group);
    let changed = super::event_for_account(member, finished.clone(), &run_view, &capabilities)
        .expect("a Group member receives an aggregate state change");
    assert_eq!(changed.kind, EventKind::GroupStateChanged);
    assert_eq!(changed.data, serde_json::json!({"group": group}));
    assert!(!changed.data.to_string().contains(&run.to_string()));
    let mut actor_view = run_view.clone();
    actor_view.readable_runs.insert(run);
    let own = super::event_for_account(actor, finished.clone(), &actor_view, &capabilities)
        .expect("the Acting User keeps the real Run event");
    assert_eq!(own.kind, EventKind::RunFinished);
    assert_eq!(own.data["run"], json!(run));
    let mut outsider_view = actor_view;
    outsider_view.readable_groups.clear();
    outsider_view.known_groups.clear();
    outsider_view.readable_runs.clear();
    assert!(super::event_for_account(Id::new(), finished, &outsider_view, &capabilities).is_none());
}

#[test]
fn member_removal_and_page_archive_events_follow_their_audience() {
    use neha::record::{Author, EventKind};
    use std::collections::HashSet;

    let member = Id::new();
    let owner = Id::new();
    let reader = Id::new();
    let outsider = Id::new();
    let page = Id::new();
    let removed = event(
        EventKind::UserRemoved,
        Author::User(member),
        None,
        serde_json::json!({"user": member, "owner": owner}),
    );
    let empty = super::Visibility {
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(super::visible_to(owner, &removed, &empty));
    assert!(super::visible_to(outsider, &removed, &empty));

    let transferred = event(
        EventKind::PageTransferred,
        Author::User(member),
        None,
        serde_json::json!({
            "page": page,
            "from": member,
            "to": owner,
            "access": {"kind": "people", "users": [reader]},
        }),
    );
    assert!(super::visible_to(owner, &transferred, &empty));
    assert!(super::visible_to(reader, &transferred, &empty));
    assert!(!super::visible_to(outsider, &transferred, &empty));

    let archived = event(
        EventKind::PageArchived,
        Author::User(member),
        None,
        serde_json::json!({"page": page, "bot": Id::new(), "archived_by": member}),
    );
    let page_view = super::Visibility {
        readable_pages: HashSet::from([page]),
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(super::visible_to(reader, &archived, &page_view));
    assert!(!super::visible_to(outsider, &archived, &empty));
}

#[test]
fn a_page_event_follows_page_access_not_the_chat() {
    use neha::record::{Author, EventKind};
    use std::collections::HashSet;

    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let page = Id::new();
    let created = event(
        EventKind::PageCreated,
        Author::Bot(bot),
        Some(owner),
        serde_json::json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": "Q3 report",
        }),
    );
    let view = super::Visibility {
        administers: false,
        usable_bots: HashSet::new(),
        readable_chats: HashSet::new(),
        readable_runs: HashSet::new(),
        readable_pages: HashSet::from([page]),
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(
        super::visible_to(owner, &created, &view),
        "the Page's owner reads it without the source Chat"
    );
    let member_view = super::Visibility {
        administers: false,
        usable_bots: HashSet::new(),
        readable_chats: HashSet::new(),
        readable_runs: HashSet::new(),
        readable_pages: HashSet::new(),
        readable_chats_known: true,
        ..Default::default()
    };
    assert!(
        !super::visible_to(member, &created, &member_view),
        "the source Chat and the Bot's access grant no Page access"
    );

    let shared = event(
        EventKind::PageAccessChanged,
        Author::User(owner),
        None,
        serde_json::json!({
            "page": page,
            "previous": {"kind": "owner_only"},
            "access": {"kind": "space"},
        }),
    );
    assert!(
        super::visible_to(member, &shared, &member_view),
        "a newly shared reader learns about the change"
    );
    let revoked = event(
        EventKind::PageAccessChanged,
        Author::User(owner),
        None,
        serde_json::json!({
            "page": page,
            "previous": {"kind": "space"},
            "access": {"kind": "owner_only"},
        }),
    );
    assert!(
        super::visible_to(member, &revoked, &member_view),
        "a revoked reader learns to drop the Page"
    );
    let private_change = event(
        EventKind::PageAccessChanged,
        Author::User(owner),
        None,
        serde_json::json!({
            "page": page,
            "previous": {"kind": "owner_only"},
            "access": {"kind": "owner_only"},
        }),
    );
    assert!(
        !super::visible_to(member, &private_change, &member_view),
        "an unrelated member learns nothing from a private Page"
    );
    let deleted = event(
        EventKind::PageDeleted,
        Author::User(owner),
        None,
        serde_json::json!({"page": page, "access": {"kind": "space"}}),
    );
    assert!(super::visible_to(member, &deleted, &member_view));
    let private_deleted = event(
        EventKind::PageDeleted,
        Author::User(owner),
        None,
        serde_json::json!({"page": page, "access": {"kind": "owner_only"}}),
    );
    assert!(
        !super::visible_to(member, &private_deleted, &member_view),
        "a private Page's deletion stays with its owner"
    );
}

/// A demotion between two catch-up pages hides the later invitation
/// changes, because each page asks for the account's current role.
#[tokio::test]
async fn a_demotion_between_catch_up_pages_hides_later_invitation_changes() {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, Ordering};

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let store = crate::store::Store::open(&home).await.unwrap();
    let user = Id::new();
    let other = Id::new();
    let invitation = || {
        neha::record::EventDraft::new(
            neha::record::EventKind::SpaceInvitationChanged,
            neha::record::Author::User(user),
            serde_json::json!({}),
        )
    };
    store
        .append(crate::store::AppendRequest::new(
            Id::new(),
            "seed",
            vec![
                invitation(),
                neha::record::EventDraft::new(
                    neha::record::EventKind::UserUpdated,
                    neha::record::Author::User(user),
                    serde_json::json!({"user": other, "role": "member"}),
                ),
                invitation(),
            ],
        ))
        .await
        .unwrap();
    let reader = store.reader();
    let (out, mut frames) = tokio::sync::mpsc::channel(8);
    let admin = AtomicBool::new(true);
    let allows = || crate::server::Visibility {
        administers: admin.swap(false, Ordering::SeqCst),
        usable_bots: std::collections::HashSet::new(),
        readable_chats: std::collections::HashSet::new(),
        readable_runs: std::collections::HashSet::new(),
        readable_pages: std::collections::HashSet::new(),
        readable_chats_known: false,
        ..Default::default()
    };
    super::catch_up(
        &reader,
        &out,
        neha::seq::Seq::ZERO,
        Some(1),
        user,
        &HashSet::new(),
        &allows,
    )
    .await
    .unwrap();
    drop(out);
    let mut changes = 0;
    while let Ok(neha::surface::ServerFrame::Snapshot { events, .. }) = frames.try_recv() {
        changes += events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::SpaceInvitationChanged)
            .count();
    }
    assert_eq!(
        changes, 1,
        "only the page read while the account administered"
    );
    store.close().await.unwrap();
}

#[test]
fn a_greeting_written_before_access_fields_derives_them_from_sandbox() {
    assert_eq!(
        super::hello_access(false, None, None, None, None),
        AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: false,
        }
    );
    assert_eq!(
        super::hello_access(true, None, None, None, None),
        AccessCapabilities::SUPPORTED
    );
    // A newer greeting declares each capability itself.
    assert_eq!(
        super::hello_access(true, Some(false), Some(true), None, None),
        AccessCapabilities {
            grants: false,
            full_access: true,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: true,
        }
    );
    // An unsandboxed greeting says so, whatever its capabilities claim.
    assert_eq!(
        super::hello_access(false, Some(false), Some(false), None, None),
        AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: false,
        }
    );
}

#[test]
fn a_v10_greeting_keeps_windows_paths_and_cwd_independent() {
    let access = super::hello_access(
        true,
        Some(false),
        Some(false),
        Some(false),
        Some(neha::folder::PathStyle::Windows),
    );
    assert_eq!(
        access,
        AccessCapabilities {
            grants: false,
            full_access: false,
            supports_cwd: false,
            path_style: neha::folder::PathStyle::Windows,
            sandboxed: true,
        }
    );
}

#[test]
fn unsandboxed_local_computers_need_an_explicit_opt_in() {
    assert!(!super::allows_unsandboxed(None));
    assert!(!super::allows_unsandboxed(Some("0")));
    assert!(!super::allows_unsandboxed(Some("yes")));
    assert!(super::allows_unsandboxed(Some("1")));
    assert!(super::allows_unsandboxed(Some("TRUE")));
}

#[test]
fn a_public_origin_keeps_an_explicit_port() {
    assert_eq!(
        super::normalize_public_url(Some("https://space.example.com:443/".to_owned()))
            .unwrap()
            .unwrap(),
        "https://space.example.com"
    );
    assert_eq!(
        super::normalize_public_url(Some("https://space.example.com:8443".to_owned()))
            .unwrap()
            .unwrap(),
        "https://space.example.com:8443"
    );
    assert!(super::normalize_public_url(Some("http://space.example.com".to_owned())).is_err());
    assert!(
        super::normalize_public_url(Some("https://space.example.com/path".to_owned())).is_err()
    );
    assert!(
        super::normalize_public_url(Some("https://user@space.example.com".to_owned())).is_err()
    );
    assert!(super::normalize_public_url(None).unwrap().is_none());
}

#[test]
fn an_authority_omits_only_its_default_port() {
    assert!(super::same_authority(
        "https://space.example.com",
        "space.example.com:443",
        "https"
    ));
    assert!(super::same_authority(
        "https://space.example.com:8443",
        "space.example.com:8443",
        "https"
    ));
    assert!(super::same_authority(
        "https://space.example.com",
        "SPACE.EXAMPLE.COM",
        "https"
    ));
    assert!(super::same_authority(
        "http://neha-abc.localhost:7337",
        "neha-abc.localhost:7337",
        "http"
    ));
    assert!(!super::same_authority(
        "https://space.example.com",
        "space.example.com:8443",
        "https"
    ));
    assert!(!super::same_authority(
        "https://space.example.com",
        "space.example.com",
        "http"
    ));
    assert!(!super::same_authority(
        "https://space.example.com:notaport",
        "space.example.com",
        "https"
    ));
    assert!(!super::same_authority(
        "https://space.example.com",
        "127.0.0.1:443",
        "https"
    ));
}

#[test]
fn a_listener_beyond_the_machine_needs_a_public_origin() {
    let loopback: std::net::SocketAddr = "127.0.0.1:7337".parse().unwrap();
    let ipv6_loopback: std::net::SocketAddr = "[::1]:7337".parse().unwrap();
    let beyond: std::net::SocketAddr = "0.0.0.0:7337".parse().unwrap();
    let public = "https://space.example.com";

    assert!(super::refuse_unencrypted_listener(loopback, None).is_ok());
    assert!(super::refuse_unencrypted_listener(ipv6_loopback, None).is_ok());
    assert!(super::refuse_unencrypted_listener(beyond, Some(public)).is_ok());
    let error = super::refuse_unencrypted_listener(beyond, None).unwrap_err();
    assert!(error.to_string().contains("TLS proxy"));
}

#[test]
fn pairing_attempts_are_reserved_atomically_and_settled_by_outcome() {
    let mut attempts = super::PairingAttempts::default();
    let ada = Id::new();
    let grace = Id::new();

    // A successful attempt frees its place at once: ten bursts of ten may
    // all start, one at a time.
    for _ in 0..10 {
        for _ in 0..10 {
            assert!(attempts.reserve(ada));
        }
        for _ in 0..10 {
            attempts.settle(ada, false);
        }
    }
    // A failed one stays counted: after ten failures the window is full.
    for _ in 0..10 {
        assert!(attempts.reserve(ada));
        attempts.settle(ada, true);
    }
    assert!(
        !attempts.reserve(ada),
        "a full window admits no more attempts"
    );
    // Another account has its own window.
    assert!(
        attempts.reserve(grace),
        "accounts are counted apart from each other"
    );
    assert!(!attempts.reserve(ada));
}

/// Decodes one command frame exactly where the socket decodes it.
///
/// The browser builds the command object as JSON text; this test anchors
/// the shapes it sends to the production `ClientFrame` decoder instead of
/// a mock.
fn decode_command_frame(command: &str) -> Result<ClientFrame, serde_json::Error> {
    serde_json::from_str(&format!(
        r#"{{"type":"command","id":"{}","command":{command}}}"#,
        Id::new()
    ))
}

#[test]
fn browser_command_frames_decode_exactly_where_the_socket_decodes_them() {
    // A command with no parameters is sent without `args`: an empty object
    // is not the unit variant's shape.
    assert!(matches!(
        decode_command_frame(r#"{"name":"provider_list"}"#),
        Ok(ClientFrame::Command {
            command: CommandCall::ProviderList,
            ..
        })
    ));
    assert!(
        decode_command_frame(r#"{"name":"provider_list","args":{}}"#).is_err(),
        "a unit command that carries args is not a frame this Space takes"
    );
    // A command whose parameters are all optional takes an empty object,
    // the shape the browser sends for a parameterless struct argument.
    assert!(matches!(
        decode_command_frame(r#"{"name":"skill_list","args":{}}"#),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillList { bot: None },
            ..
        })
    ));
    let skill = Id::new();
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"mcp_tools","args":{{"server":"{skill}"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::McpTools { server: found },
            ..
        }) if found == skill
    ));
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"skill_detail","args":{{"skill":"{skill}"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillDetail {
                skill: found,
                script: None,
            },
            ..
        }) if found == skill
    ));
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"skill_detail","args":{{"skill":"{skill}","script":"run.sh"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillDetail {
                skill: found,
                script: Some(script),
            },
            ..
        }) if found == skill && script == "run.sh"
    ));
    assert!(matches!(
        decode_command_frame(&format!(
            r#"{{"name":"skill_update","args":{{"skill":"{skill}","description":"d","body":"b"}}}}"#
        )),
        Ok(ClientFrame::Command {
            command: CommandCall::SkillUpdate(arguments),
            ..
        }) if arguments.skill == skill && arguments.scripts.is_none()
    ));
}

#[test]
fn a_sign_in_cookie_is_scoped_to_the_flow() {
    let sign_in = Id::new();
    let name = super::sign_in_cookie_name(sign_in);
    // The name carries the sign-in, and a UUID's text is a cookie-name
    // token: letters, digits, and hyphens.
    assert_eq!(name, format!("neha_signin_{sign_in}"));
    assert!(
        sign_in
            .to_string()
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-'),
        "a UUID's text is a cookie-name token"
    );
    let cookie = super::sign_in_cookie(sign_in, "a-nonce", false);
    assert!(
        cookie.starts_with(&format!("{name}=a-nonce;")),
        "the cookie's name is the flow's and carries its nonce: {cookie}"
    );
    for attribute in [
        "HttpOnly",
        "SameSite=Lax",
        "Path=/api/mcp/signin",
        "Max-Age=600",
    ] {
        assert!(
            cookie.contains(attribute),
            "{attribute} missing from {cookie}"
        );
    }
    assert!(
        !cookie.contains("Secure"),
        "a plain-HTTP Space sets no Secure cookie: {cookie}"
    );
    assert!(super::sign_in_cookie(sign_in, "a-nonce", true).contains("; Secure"));
    let cleared = super::sign_in_cookie_cleared(sign_in, true);
    assert!(
        cleared.starts_with(&format!("{name}=;")),
        "the clearing header names the flow's cookie: {cleared}"
    );
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    assert!(cleared.contains("; Secure"), "{cleared}");
    // Two flows never share a name, so one flow's binding is another's
    // never to write or clear.
    assert_ne!(name, super::sign_in_cookie_name(Id::new()));
}
#[test]
fn a_workspace_path_may_come_from_another_platform() {
    assert!(super::is_absolute_path("/home/ada/.neha/workspace"));
    assert!(super::is_absolute_path(r"C:\Users\ada\neha\workspace"));
    assert!(super::is_absolute_path(r"\\server\share\workspace"));
    assert!(!super::is_absolute_path("relative/workspace"));
    assert!(!super::is_absolute_path("C:relative"));
}

#[tokio::test]
async fn each_5xx_logs_one_correlated_error_with_its_cause() {
    use std::sync::{Arc, Mutex};

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt as _;
    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    #[derive(Clone, Default)]
    struct Fields(Arc<Mutex<Vec<Vec<String>>>>);
    struct Record(Vec<String>);
    impl Visit for Record {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }
    impl<S: Subscriber> Layer<S> for Fields {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = Record(vec![format!("level={}", event.metadata().level())]);
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    let fields = Fields::default();
    let subscriber = tracing_subscriber::registry().with(fields.clone());
    let _guard = tracing::subscriber::set_default(subscriber);

    async fn send(path: &str) -> (StatusCode, String) {
        let app = axum::Router::new()
            .route(
                "/plain",
                axum::routing::get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .route(
                "/classified",
                axum::routing::get(|| async { super::ApiError::unavailable("push is off") }),
            )
            .layer(axum::middleware::from_fn(super::trace_request));
        let response = app
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let request_id = response
            .headers()
            .get("x-request-id")
            .expect("the response names its request")
            .to_str()
            .unwrap()
            .to_owned();
        (status, request_id)
    }

    let (plain_status, plain_id) = send("/plain").await;
    assert_eq!(plain_status, StatusCode::INTERNAL_SERVER_ERROR);
    let (classified_status, classified_id) = send("/classified").await;
    assert_eq!(classified_status, StatusCode::SERVICE_UNAVAILABLE);

    let events = fields.0.lock().unwrap();
    let errors: Vec<&Vec<String>> = events
        .iter()
        .filter(|record| record.iter().any(|field| field == "level=ERROR"))
        .collect();
    assert_eq!(
        errors.len(),
        2,
        "each 5xx logs exactly one error: {events:?}"
    );
    let find = |request_id: &str| {
        errors
            .iter()
            .find(|record| {
                record
                    .iter()
                    .any(|field| field == &format!("request_id={request_id}"))
            })
            .unwrap_or_else(|| panic!("no error names {request_id}: {errors:?}"))
    };
    let plain = find(&plain_id);
    assert!(plain.iter().any(|field| field == "event=http.failed"));
    assert!(plain.iter().any(|field| field == "status=500"));
    assert!(plain.iter().any(|field| field == "error_kind=internal"));
    let classified = find(&classified_id);
    assert!(classified.iter().any(|field| field == "event=http.failed"));
    assert!(classified.iter().any(|field| field == "status=503"));
    assert!(
        classified
            .iter()
            .any(|field| field == "error_kind=unavailable")
    );
}

/// The `VaultSaved` shape a client published before `sealed` existed. Its
/// decoder rejects any field it does not name, so projecting the generated
/// reference away is what keeps the event readable for that client.
///
/// The fields exist so the published decoder can accept the projected
/// event; decoding is the assertion, so none is read afterwards.
#[allow(dead_code)]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BaselineVaultSaved {
    entry: Id,
    owner: Id,
    kind: neha::vault::VaultKind,
    name: String,
    label: String,
    hint: String,
    bots: neha::vault::VaultBots,
    #[serde(default)]
    request: Option<Id>,
    #[serde(default)]
    replaced: Option<Id>,
}

#[tokio::test]
async fn a_baseline_vault_reader_never_sees_the_generation_reference() {
    use std::collections::HashSet;

    use neha::record::{Author, EventDraft, EventKind};
    use neha::seq::Seq;

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let store = crate::store::Store::open(&home).await.unwrap();
    let user = Id::new();
    let entry = Id::new();
    let generation = Id::new();
    store
        .append(crate::store::AppendRequest::new(
            Id::new(),
            "seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    serde_json::json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(user),
                    serde_json::json!({
                        "entry": entry,
                        "owner": user,
                        "kind": "secret",
                        "name": "site-api-key",
                        "label": "Site API key",
                        "hint": "Call the site.",
                        "bots": "all",
                        "sealed": generation,
                    }),
                )
                .acting(user),
            ],
        ))
        .await
        .unwrap();
    let page = store.events_from(Seq::ZERO, 10).await.unwrap();
    let saved = page
        .events
        .into_iter()
        .find(|event| event.kind == EventKind::VaultSaved)
        .expect("the saved event");

    // A subscriber that declared only the original vault capability reads
    // the published shape: no generation key, and its strict decoder is
    // satisfied.
    let baseline: HashSet<String> = [neha::surface::VAULT_CAPABILITY.to_owned()]
        .into_iter()
        .collect();
    let projected = super::project_event(saved.clone(), &baseline);
    assert!(
        projected.data.get("sealed").is_none(),
        "a baseline reader never sees the generation: {}",
        projected.data
    );
    let decoded: BaselineVaultSaved =
        serde_json::from_value(projected.data).expect("a baseline shape decodes");
    assert_eq!(decoded.entry, entry);
    assert_eq!(decoded.owner, user);

    // A caller that named `vault_update` reads the generation the record
    // keeps, and the record itself still holds it.
    let capable: HashSet<String> = [
        neha::surface::VAULT_CAPABILITY.to_owned(),
        neha::surface::VAULT_UPDATE_CAPABILITY.to_owned(),
    ]
    .into_iter()
    .collect();
    let projected = super::project_event(saved, &capable);
    assert_eq!(projected.data["sealed"], serde_json::json!(generation));
    assert_eq!(
        serde_json::from_value::<neha::record::VaultSaved>(projected.data)
            .expect("the recorded shape decodes")
            .sealed,
        Some(generation)
    );
}

#[tokio::test]
async fn a_start_warns_about_legacy_vault_files_and_leaves_them() {
    use std::sync::{Arc, Mutex};

    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    #[derive(Clone, Default)]
    struct Fields(Arc<Mutex<Vec<Vec<String>>>>);
    struct Record(Vec<String>);
    impl Visit for Record {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }
    impl<S: Subscriber> Layer<S> for Fields {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = Record(vec![format!("level={}", event.metadata().level())]);
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let legacy = home
        .root()
        .join("secrets")
        .join(format!("vault-{}.key", Id::new()));
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"old sealed value").unwrap();
    let fields = Fields::default();
    let subscriber = tracing_subscriber::registry().with(fields.clone());
    let _guard = tracing::subscriber::set_default(subscriber);

    let server = super::SpaceServer::open(home)
        .await
        .expect("old Vault files do not fail the start");
    drop(server);

    assert!(legacy.exists(), "the old value is never deleted");
    let events = fields.0.lock().unwrap();
    assert!(events.iter().any(|record| {
        record
            .iter()
            .any(|field| field == "event=vault.legacy_files")
    }));
    assert!(
        events
            .iter()
            .any(|record| record.iter().any(|field| field == "level=WARN"))
    );
}

#[tokio::test]
async fn a_stop_waits_for_a_live_socket_before_it_returns() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = std::sync::Arc::new(super::SpaceServer::open(home).await.unwrap());
    let live = super::AcceptedSocket::enter(std::sync::Arc::clone(&server));
    let mut wait = Box::pin(server.wait_for_accepted_sockets());

    // One poll and no sleep: the wait must be pending while a socket is
    // live, not complete on a guess.
    let polled = futures_util::future::poll_immediate(wait.as_mut()).await;
    assert!(
        polled.is_none(),
        "the wait completed while a socket was live"
    );
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    drop(live);
    tokio::time::timeout(std::time::Duration::from_secs(1), wait)
        .await
        .expect("the wait completes once the socket ends");
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the wait leaves no live socket behind"
    );
    drop(server);
}

#[tokio::test]
async fn an_accepted_socket_is_counted_until_its_handler_returns() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let server = std::sync::Arc::new(super::SpaceServer::open(home).await.unwrap());
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a new server has no accepted socket"
    );

    let live = super::AcceptedSocket::enter(std::sync::Arc::clone(&server));
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "an accepted socket is counted while its handler runs"
    );
    drop(live);
    assert_eq!(
        server
            .live_sockets
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the count returns to zero when the handler ends"
    );
    drop(server);
}

#[tokio::test]
async fn a_second_space_on_one_home_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let home = crate::home::Home::open(directory.path()).unwrap();
    let record = home.db_path();
    let server = super::SpaceServer::open(home.clone()).await.unwrap();
    let before = std::fs::read(&record).unwrap_or_default();

    // A second server on the same home stops at the home lock: it opens no
    // record, so a stale replay cannot undo what the first Space appends.
    let error = super::SpaceServer::open(home.clone())
        .await
        .err()
        .expect("a second Space on the same home must be refused");
    assert!(
        matches!(
            error,
            super::ServerError::HomeLock(crate::home::HomeLockError::Busy)
        ),
        "the refusal is the occupied-home error: {error:?}"
    );
    assert_eq!(
        std::fs::read(&record).unwrap_or_default(),
        before,
        "the refused start leaves the record untouched"
    );

    // The first Space keeps the home while it lives; once it drops, the OS
    // releases the lock and the same home opens again.
    drop(server);
    super::SpaceServer::open(home).await.unwrap();
}
