//! `computer_set_update_policy`, `computer_apply_update`, and the
//! `space_update_computer` tool path.

use std::sync::Arc;

use ed25519_dalek::SigningKey;
use neha::error::ErrorCode;
use neha::record::ComputerUpdatePolicy;
use neha::surface::CommandCall;
use neha_crypto::release_manifest::{
    ReleaseArtifact, ReleaseManifest, canonical_manifest_bytes, sign_manifest,
};
use neha_loop::tools::{SpaceManagementCall, UpdateComputerArguments};
use neha_net::net::SecurityPolicy;
use reqwest::Url;
use serde_json::json;
use sha2::{Digest as _, Sha256};

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use crate::computer_link::HelloMetadata;
use crate::computer_updates::{ComputerUpdates, ComputerUpdatesConfig};
use neha::computer::ComputerUpdateCapability;

fn local_computer(owner: Id, computer: Id, name: &str) -> EventDraft {
    EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(owner),
        json!({
            "computer": computer,
            "owner": owner,
            "kind": "local",
            "workspace": "/tmp/laptop",
            "name": name,
        }),
    )
}

/// A Space where Ada owns a Local Laptop and a Hosted Computer, and Grace
/// owns her own Local Computer.
async fn setup() -> (TestSpace, Account, Id, Id, Account, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let other = account(false);
    let laptop = Id::new();
    let hosted = Id::new();
    let other_laptop = Id::new();
    space
        .record(
            Id::new(),
            "update-policy-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other.id),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                local_computer(owner.id, laptop, "Laptop"),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": hosted,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "workspaces/hosted",
                        "name": "Hosted",
                    }),
                ),
                local_computer(other.id, other_laptop, "Other"),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    (space, owner, laptop, hosted, other, other_laptop)
}

fn session() -> crate::identity::Session {
    crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: None,
    }
}

#[tokio::test]
async fn only_the_owner_of_a_local_computer_sets_its_update_policy() {
    let (space, owner, laptop, hosted, other, other_laptop) = setup().await;
    let session = session();

    // A Hosted Computer has no update policy, and another User's Local
    // Computer reads as absent.
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerSetUpdatePolicy {
                computer: hosted,
                policy: ComputerUpdatePolicy::Auto,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let error = refused(
        execute(
            &space.context(),
            &other,
            &session,
            Id::new(),
            CommandCall::ComputerSetUpdatePolicy {
                computer: laptop,
                policy: ComputerUpdatePolicy::Auto,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // The owner sets Auto, and the answer, the Hot state, and a freshly
    // hydrated store all agree.
    let outcome = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerSetUpdatePolicy {
            computer: laptop,
            policy: ComputerUpdatePolicy::Auto,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["update_policy"], "auto");
    assert_eq!(
        outcome.result["update_progress"],
        serde_json::Value::Null,
        "an update that never started shows no progress"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.computers[&laptop].update_policy,
            Some(ComputerUpdatePolicy::Auto)
        );
        assert_eq!(
            state.computers[&other_laptop].update_policy, None,
            "another User's machine is untouched"
        );
    }
    let reopened = neha_record_sql::store::Store::open(&space.home)
        .await
        .unwrap()
        .open_projected()
        .await
        .unwrap();
    assert_eq!(
        reopened
            .shared_state()
            .read()
            .unwrap()
            .computers
            .get(&laptop)
            .unwrap()
            .update_policy,
        Some(ComputerUpdatePolicy::Auto),
        "the stored policy hydrates back into a new process's Hot state"
    );
    reopened.backend().close().await.unwrap();

    // The owner can return to asking before every update.
    let outcome = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerSetUpdatePolicy {
            computer: laptop,
            policy: ComputerUpdatePolicy::Ask,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["update_policy"], "ask");
}

#[tokio::test]
async fn applying_an_update_refuses_another_users_machine_and_an_offline_one() {
    let (space, owner, laptop, _hosted, _other, other_laptop) = setup().await;
    let session = session();

    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerApplyUpdate {
                computer: other_laptop,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // The owner's own machine is offline: the refusal says so and changes
    // nothing, since a dispatch leaves no event behind.
    let before = space
        .plane
        .state
        .read()
        .unwrap()
        .computers
        .get(&laptop)
        .unwrap()
        .clone();
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerApplyUpdate { computer: laptop },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert!(error.message().contains("offline"), "{}", error.message());
    assert_eq!(
        *space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&laptop)
            .unwrap(),
        before
    );
    assert!(space.plane.links.tracked_update(laptop).is_none());
}

#[tokio::test]
async fn the_bot_tool_refuses_another_users_machine_before_any_card() {
    let space = TestSpace::open().await;
    let (owner, bot, chat, run, _) =
        super::test_support::primary_bot_fixture(&space, Id::new(), "Ada", true, &[]).await;
    let grace = Id::new();
    let laptop = Id::new();
    let other_laptop = Id::new();
    space
        .record(
            Id::new(),
            "update-tool-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(grace),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                local_computer(owner, laptop, "Laptop"),
                local_computer(grace, other_laptop, "Other"),
            ],
            json!({}),
        )
        .await;
    let log = super::test_support::run_log_for(&space, (owner, bot, chat, run));
    let error = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::UpdateComputer(UpdateComputerArguments {
            computer: other_laptop,
        }),
    )
    .await
    .expect_err("another User's Computer reads as absent");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert!(
        log.cards.lock().unwrap().is_empty(),
        "no card is shown for a machine the acting User does not own"
    );

    // The owner's own offline machine reaches the dispatch and is refused
    // there with the offline reason, again without a card.
    let error = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::UpdateComputer(UpdateComputerArguments { computer: laptop }),
    )
    .await
    .expect_err("an offline machine cannot be updated");
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert!(log.cards.lock().unwrap().is_empty());
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Opens an operator release directory with one Desktop installer so the
/// command entry can resolve a real Space update for a Desktop Computer.
fn desktop_updates(space: &TestSpace) -> (Arc<ComputerUpdates>, tempfile::TempDir) {
    let key = SigningKey::from_bytes(&[7_u8; 32]);
    let root = tempfile::tempdir().unwrap();
    let releases = root.path().join("releases");
    std::fs::create_dir_all(&releases).unwrap();
    let feed = b"version: 2027.1.1\nfiles:\n  - url: Neha-Setup-2027.1.1.exe\n    sha512: abc\n";
    let installer = b"desktop installer bytes";
    let filename = "Neha-Setup-2027.1.1.exe";
    std::fs::write(releases.join("latest.yml"), feed).unwrap();
    std::fs::write(releases.join(filename), installer).unwrap();
    let manifest = ReleaseManifest {
        version: neha::build_info::APP_VERSION.to_owned(),
        build_id: "feedbeef0001".to_owned(),
        channel_version: neha_computer::channel::CHANNEL_VERSION,
        min_channel_version: neha_computer::channel::MIN_CHANNEL_VERSION,
        published_at: "2027-01-01T00:00:00Z".to_owned(),
        artifacts: [
            (
                "desktop/latest.yml".to_owned(),
                ReleaseArtifact {
                    filename: "latest.yml".to_owned(),
                    sha256: sha256_hex(feed),
                    size: feed.len() as u64,
                },
            ),
            (
                format!("desktop/{filename}"),
                ReleaseArtifact {
                    filename: filename.to_owned(),
                    sha256: sha256_hex(installer),
                    size: installer.len() as u64,
                },
            ),
        ]
        .into_iter()
        .collect(),
    };
    std::fs::write(
        releases.join("manifest.json"),
        canonical_manifest_bytes(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(
        releases.join("manifest.json.sig"),
        format!("{}\n", sign_manifest(&manifest, &key).unwrap()),
    )
    .unwrap();
    let config = ComputerUpdatesConfig {
        releases_dir: Some(releases),
        operator_key: Some(key.verifying_key()),
        official_key: None,
        upstream: Url::parse("http://127.0.0.1:9/releases/v9.9.9/").unwrap(),
        allow_trusted_space_build: false,
        cache_dir: None,
        cache_limit: crate::computer_updates::cache::DEFAULT_LIMIT_BYTES,
        manifest_ttl: crate::computer_updates::DEFAULT_MANIFEST_TTL,
        security: SecurityPolicy::default(),
    };
    let updates = ComputerUpdates::open(
        config,
        space.home.root(),
        Arc::clone(&space.plane.secrets),
        space.plane.store.record(),
        env!("NEHA_TARGET_TRIPLE"),
    )
    .unwrap();
    (updates, root)
}

#[tokio::test]
async fn a_maintenance_channel_desktop_receives_install_when_ready_through_apply_update() {
    let (space, owner, laptop, _hosted, _other, _other_laptop) = setup().await;
    let (updates, _releases) = desktop_updates(&space);
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let _maintenance = space
        .plane
        .links
        .register_maintenance(
            laptop,
            neha_computer::channel::CHANNEL_VERSION,
            HelloMetadata {
                app_version: Some("2026.11.1".to_owned()),
                target_triple: Some("x86_64-pc-windows-msvc".to_owned()),
                update_capability: Some(ComputerUpdateCapability::DesktopApp),
                capabilities: vec![neha::computer::DESKTOP_REMOTE_INSTALL_CAPABILITY.to_owned()],
                ..HelloMetadata::default()
            },
            frames,
        )
        .expect("a maintenance channel registers without a working link");
    let context = space.context_builder().updates(Some(&updates)).build();
    let session = session();
    let outcome = execute(
        &context,
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerApplyUpdate { computer: laptop },
    )
    .await
    .expect("a blocked Desktop Computer updates over its maintenance channel");
    assert_eq!(outcome.result["update_status"], "updating");
    match outgoing
        .try_recv()
        .expect("the update frame reached the maintenance channel")
    {
        neha_computer::channel::HostFrame::ApplyUpdate {
            request_id,
            target_version,
            expected_sha256,
            desktop_feed_ticket,
            install_when_ready,
            ..
        } => {
            assert!(!request_id.is_empty());
            assert_eq!(target_version, neha::build_info::APP_VERSION);
            assert!(expected_sha256.is_some());
            assert!(desktop_feed_ticket.is_some());
            assert!(
                install_when_ready,
                "a maintenance-channel Desktop shell that reported desktop_remote_install is asked to install when ready"
            );
        }
        other => panic!("expected ApplyUpdate, got {other:?}"),
    }
    updates.wait_for_fills().await;
}
