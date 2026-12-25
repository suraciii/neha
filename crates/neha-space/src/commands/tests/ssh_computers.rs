//! Command tests for SSH Computers.
//!
//! Each test reaches an in-process SSH server on loopback, so the command
//! surface is exercised against a real SSH and SFTP peer without a network.

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use neha::error::ErrorCode;
use neha::record::{ComputerSharing, LocalExecutionPolicy, SshAuthKind, SshComputerConfig};
use neha::surface::SshAuthInput;
use neha::surface::{CommandCall, ComputerSshCreate, ComputerSshProbe, ComputerSshUpdate};
use serde_json::json;

use crate::commands::computers::{
    pause_ssh_probe_before_credential_for_test, pause_ssh_update_before_append_for_test,
};
use crate::commands::responses::SshProbeResult;
use crate::secrets::SshSecret;
use neha_ssh::SshStatus;
use neha_ssh::mock::test_support::{MockHooks, MockSshServer, StallGate};

/// A fingerprint the mock server cannot present.
const WRONG_FINGERPRINT: &str = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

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

/// An SSH Computer's recorded settings pointing at one mock server.
fn config(server: &MockSshServer, read_only: bool) -> SshComputerConfig {
    SshComputerConfig {
        host: "127.0.0.1".to_owned(),
        port: server.port(),
        username: "tester".to_owned(),
        host_key_fingerprint: server.fingerprint().to_owned(),
        auth_kind: SshAuthKind::Password,
        read_only,
    }
}

/// One Space, its owner, and one mock SSH host.
struct Fixture {
    space: TestSpace,
    owner: Account,
    server: MockSshServer,
}

impl Fixture {
    async fn open() -> Self {
        Self::open_with(MockSshServer::start().await).await
    }

    /// Opens the fixture over one given mock server.
    async fn open_with(server: MockSshServer) -> Self {
        let space = TestSpace::open().await;
        let owner = account(true);
        space
            .record(
                Id::new(),
                "ssh-setup",
                vec![EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                )],
                json!({"owner": owner.id}),
            )
            .await;
        Self {
            space,
            owner,
            server,
        }
    }

    fn password(&self) -> SshAuthInput {
        SshAuthInput::Password {
            password: self.server.password().to_owned(),
        }
    }

    fn create_call(&self, name: &str) -> CommandCall {
        CommandCall::ComputerSshCreate(self.create_arguments(
            name,
            "127.0.0.1",
            self.server.port(),
            self.server.fingerprint(),
        ))
    }

    /// One create request for an explicit endpoint and confirmed host key.
    fn create_arguments(
        &self,
        name: &str,
        host: &str,
        port: u16,
        host_key_fingerprint: &str,
    ) -> ComputerSshCreate {
        ComputerSshCreate {
            name: name.to_owned(),
            host: host.to_owned(),
            port,
            username: "tester".to_owned(),
            auth: self.password(),
            host_key_fingerprint: host_key_fingerprint.to_owned(),
            working_dir: Some("/srv".to_owned()),
            sharing: ComputerSharing::Shared,
            read_only: false,
        }
    }

    async fn command(&self, call: CommandCall) -> Result<Outcome, ApiError> {
        execute(
            &self.space.context(),
            &self.owner,
            &session(),
            Id::new(),
            call,
        )
        .await
    }

    async fn command_as(&self, account: &Account, call: CommandCall) -> Result<Outcome, ApiError> {
        execute(&self.space.context(), account, &session(), Id::new(), call).await
    }

    async fn create(&self, name: &str) -> ComputerView {
        let outcome = self.command(self.create_call(name)).await.unwrap();
        serde_json::from_value(outcome.result).unwrap()
    }

    async fn list(&self) -> Vec<ComputerView> {
        let outcome = self.command(CommandCall::ComputerList).await.unwrap();
        serde_json::from_value(outcome.result).unwrap()
    }

    fn probe_call(
        &self,
        computer: Option<Id>,
        auth: Option<SshAuthInput>,
        host_key_fingerprint: Option<String>,
    ) -> CommandCall {
        let recorded = config(&self.server, false);
        CommandCall::ComputerSshProbe(ComputerSshProbe {
            computer,
            host: recorded.host,
            port: recorded.port,
            username: recorded.username,
            auth,
            host_key_fingerprint,
        })
    }

    fn update(computer: Id) -> ComputerSshUpdate {
        ComputerSshUpdate {
            computer,
            name: None,
            host: None,
            port: None,
            username: None,
            auth: None,
            host_key_fingerprint: None,
            working_dir: None,
            sharing: None,
            read_only: None,
        }
    }
}

fn probe_result(outcome: Outcome) -> SshProbeResult {
    serde_json::from_value(outcome.result).unwrap()
}

#[tokio::test]
async fn a_two_step_probe_learns_the_host_key_before_it_sends_a_credential() {
    let fixture = Fixture::open().await;
    let authentications = fixture.server.authentications();
    let first = probe_result(
        fixture
            .command(fixture.probe_call(None, None, None))
            .await
            .unwrap(),
    );
    assert!(first.reachable);
    assert_eq!(
        first.host_key_fingerprint.as_deref(),
        Some(fixture.server.fingerprint())
    );
    assert_eq!(first.key_type.as_deref(), Some("ssh-ed25519"));
    assert!(
        first.methods.iter().any(|method| method == "password")
            && first.methods.iter().any(|method| method == "publickey"),
        "{:?}",
        first.methods
    );
    assert!(!first.auth_ok);
    assert_eq!(
        fixture.server.authentications(),
        authentications,
        "the first step sends no credential"
    );

    // A credential without a confirmed pin is refused before any address is
    // dialed.
    let error = refused(
        fixture
            .command(fixture.probe_call(None, Some(fixture.password()), None))
            .await,
    );
    assert!(
        error
            .message()
            .contains("confirm the host key fingerprint before testing credentials"),
        "{}",
        error.message()
    );

    // A pin that does not match fails closed and names both fingerprints.
    let mismatched = probe_result(
        fixture
            .command(fixture.probe_call(
                None,
                Some(fixture.password()),
                Some(WRONG_FINGERPRINT.to_owned()),
            ))
            .await
            .unwrap(),
    );
    assert!(mismatched.reachable);
    assert!(!mismatched.auth_ok);
    assert!(!mismatched.sftp_ok);
    let error = mismatched.error.expect("the mismatch is explained");
    assert!(error.contains(WRONG_FINGERPRINT), "{error}");
    assert!(error.contains(fixture.server.fingerprint()), "{error}");

    // The pinned sign-in reports the sign-in, the SFTP subsystem, and the
    // server's default directory.
    let signed_in = probe_result(
        fixture
            .command(fixture.probe_call(
                None,
                Some(fixture.password()),
                Some(fixture.server.fingerprint().to_owned()),
            ))
            .await
            .unwrap(),
    );
    assert!(signed_in.auth_ok, "{signed_in:?}");
    assert!(signed_in.sftp_ok, "{signed_in:?}");
    assert_eq!(signed_in.error, None);
    let expected = std::fs::canonicalize(fixture.server.root()).unwrap();
    assert_eq!(
        signed_in.default_cwd.as_deref(),
        Some(expected.to_string_lossy().as_ref())
    );
    assert!(
        !serde_json::to_string(&signed_in)
            .unwrap()
            .contains(fixture.server.password()),
        "a probe answer carries no credential"
    );
}

#[tokio::test]
async fn creating_an_ssh_computer_obeys_the_outbound_address_policy() {
    let mut fixture = Fixture::open().await;
    fixture
        .space
        .update_config(|config| config.policy.security.allow_private_endpoints = false);

    let error = refused(fixture.command(fixture.create_call("Build Box")).await);
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error
            .message()
            .contains("this Space reaches public hosts only"),
        "{}",
        error.message()
    );
    assert!(fixture.list().await.is_empty());
}

#[tokio::test]
async fn creating_an_ssh_computer_refuses_a_proxy_delegated_deployment() {
    let mut fixture = Fixture::open().await;
    fixture.space.update_config(|config| {
        config.policy.security.allow_private_endpoints = false;
        config.policy.security.outbound_proxy = Some("http://proxy.tenant.test:3128".into());
    });
    let pool = neha_ssh::SshPool::new(
        fixture.space.plane.secrets.clone(),
        neha_ssh::SshEgress {
            allow_private: false,
            allowlist: std::sync::Arc::from([]),
            proxy_delegated: true,
        },
    );
    let context = crate::commands::CommandContext {
        ssh: &pool,
        ..fixture.space.context()
    };

    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session(),
            Id::new(),
            fixture.create_call("Build Box"),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("HTTP proxy"),
        "the refusal names the proxy this deployment relies on: {}",
        error.message()
    );
    assert!(fixture.list().await.is_empty());
}

#[tokio::test]
async fn creating_an_ssh_computer_checks_the_host_key_before_it_records_anything() {
    let fixture = Fixture::open().await;
    let authentications = fixture.server.authentications();

    // The mock presents its own key, not the one the caller confirmed.
    let error = refused(
        fixture
            .command(CommandCall::ComputerSshCreate(fixture.create_arguments(
                "Build Box",
                "127.0.0.1",
                fixture.server.port(),
                WRONG_FINGERPRINT,
            )))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains(WRONG_FINGERPRINT),
        "{}",
        error.message()
    );
    assert!(
        error.message().contains(fixture.server.fingerprint()),
        "the refusal names the key the host presented: {}",
        error.message()
    );
    assert_eq!(
        fixture.server.authentications(),
        authentications,
        "the host key check sends no credential"
    );
    assert!(
        fixture.list().await.is_empty(),
        "a refused host key records no Computer"
    );
}

#[tokio::test]
async fn creating_an_ssh_computer_refuses_a_host_that_does_not_answer() {
    let fixture = Fixture::open().await;
    // Keep a bound-but-unlistening socket alive so the ephemeral port stays
    // reserved and refuses connections at once without a bind-and-drop race.
    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = reserved.local_addr().unwrap().port();

    let error = refused(
        fixture
            .command(CommandCall::ComputerSshCreate(fixture.create_arguments(
                "Build Box",
                "127.0.0.1",
                port,
                fixture.server.fingerprint(),
            )))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("127.0.0.1"),
        "the refusal names the host: {}",
        error.message()
    );
    assert!(
        fixture.list().await.is_empty(),
        "an unreachable host records no Computer"
    );
    drop(reserved);
}

#[tokio::test]
async fn creating_an_ssh_computer_records_its_settings_and_seals_its_credential() {
    let fixture = Fixture::open().await;
    let command = Id::new();
    let outcome = execute(
        &fixture.space.context(),
        &fixture.owner,
        &session(),
        command,
        fixture.create_call("Build Box"),
    )
    .await
    .unwrap();
    let view: ComputerView = serde_json::from_value(outcome.result.clone()).unwrap();
    assert_eq!(view.kind, "ssh");
    assert_eq!(view.working_dir, "/srv");
    assert_eq!(view.owner, fixture.owner.id);
    assert_eq!(view.ssh_status, Some(SshStatus::Ready));
    assert!(view.online);
    assert_eq!(view.sandboxed, Some(false));
    assert!(!view.supports_grants);
    assert!(!view.supports_full_access);
    assert!(view.supports_cwd);
    assert_eq!(view.path_style, neha::folder::PathStyle::Posix);
    let recorded = view.ssh.clone().expect("the view carries its settings");
    assert_eq!(recorded.host, "127.0.0.1");
    assert_eq!(recorded.port, fixture.server.port());
    assert_eq!(recorded.username, "tester");
    assert_eq!(recorded.host_key_fingerprint, fixture.server.fingerprint());
    assert_eq!(recorded.auth_kind, SshAuthKind::Password);
    assert!(!recorded.read_only);

    let stored = fixture
        .space
        .plane
        .secrets
        .ssh_credential(view.id)
        .await
        .unwrap()
        .expect("the credential is sealed beside the record");
    assert_eq!(
        stored,
        crate::secrets::SshSecret::Password {
            password: fixture.server.password().to_owned(),
        }
    );

    let listed = fixture.list().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, view.id);
    assert_eq!(listed[0].ssh_status, Some(SshStatus::Ready));

    // The credential is in none of the command's durable facts.
    let password = fixture.server.password();
    assert!(!outcome.result.to_string().contains(password));
    assert!(
        !serde_json::to_string(&outcome.events)
            .unwrap()
            .contains(password)
    );
    let record = fixture
        .space
        .plane
        .store
        .command(command)
        .await
        .unwrap()
        .expect("the command is recorded");
    assert!(
        !record.fingerprint.contains(password),
        "the recorded fingerprint does not carry the credential"
    );
}

#[tokio::test]
async fn an_ssh_computer_has_a_per_user_limit() {
    let fixture = Fixture::open().await;
    let mut drafts = Vec::new();
    for index in 0..20 {
        drafts.push(EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(fixture.owner.id),
            json!({
                "computer": Id::new(),
                "owner": fixture.owner.id,
                "kind": "ssh",
                "workspace": "/srv",
                "name": format!("Build {index}"),
                "sharing": "shared",
                "ssh": config(&fixture.server, false),
            }),
        ));
    }
    fixture
        .space
        .record(
            Id::new(),
            "ssh-full",
            drafts,
            json!({"owner": fixture.owner.id}),
        )
        .await;

    let error = refused(fixture.command(fixture.create_call("One More")).await);
    assert_eq!(error.code(), ErrorCode::Quota);
    assert!(
        error.message().contains("20 SSH Computers"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn only_its_owner_can_probe_or_change_an_ssh_computer() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let member = account(false);
    fixture
        .space
        .record(
            Id::new(),
            "ssh-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({"user": member.id}),
        )
        .await;

    // A Member still creates SSH Computers of their own.
    let own = fixture
        .command_as(&member, fixture.create_call("Eve's Box"))
        .await
        .unwrap();
    let own: ComputerView = serde_json::from_value(own.result).unwrap();
    assert_eq!(own.owner, member.id);

    let error = refused(
        fixture
            .command_as(&member, fixture.probe_call(Some(view.id), None, None))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let error = refused(
        fixture
            .command_as(
                &member,
                CommandCall::ComputerSshUpdate(ComputerSshUpdate {
                    read_only: Some(true),
                    ..Fixture::update(view.id)
                }),
            )
            .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_saved_computer_re_tests_only_against_its_saved_host_key() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let connections = fixture.server.connections();
    let authentications = fixture.server.authentications();

    // Without a credential of its own, the call would reuse the saved
    // password; the saved pin must then still decide which host may see it.
    let error = refused(
        fixture
            .command(fixture.probe_call(Some(view.id), None, Some(WRONG_FINGERPRINT.to_owned())))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        error.message(),
        "re-testing a saved SSH Computer uses its saved host key fingerprint"
    );
    assert_eq!(
        fixture.server.connections(),
        connections,
        "a different pin is refused before any dial"
    );
    assert_eq!(
        fixture.server.authentications(),
        authentications,
        "a different pin never receives the saved credential"
    );
}

#[tokio::test]
async fn an_update_checks_a_new_host_key_before_it_records_the_change() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let other = MockSshServer::start().await;

    let error = refused(
        fixture
            .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
                port: Some(other.port()),
                host_key_fingerprint: Some(WRONG_FINGERPRINT.to_owned()),
                ..Fixture::update(view.id)
            }))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains(WRONG_FINGERPRINT),
        "{}",
        error.message()
    );
    assert!(
        error.message().contains(other.fingerprint()),
        "the refusal names the key the new host presented: {}",
        error.message()
    );
    assert_eq!(
        other.authentications(),
        0,
        "the host key check sends no credential"
    );
    let listed = fixture.list().await;
    let recorded = listed[0]
        .ssh
        .as_ref()
        .expect("the view carries its settings");
    assert_eq!(
        recorded.port,
        fixture.server.port(),
        "a refused change is not recorded"
    );
    assert_eq!(recorded.host_key_fingerprint, fixture.server.fingerprint());

    // The same move is recorded once the key the host presents is confirmed.
    let outcome = fixture
        .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            port: Some(other.port()),
            host_key_fingerprint: Some(other.fingerprint().to_owned()),
            ..Fixture::update(view.id)
        }))
        .await
        .unwrap();
    let updated: ComputerView = serde_json::from_value(outcome.result).unwrap();
    let recorded = updated.ssh.expect("the updated view carries its settings");
    assert_eq!(recorded.port, other.port());
    assert_eq!(recorded.host_key_fingerprint, other.fingerprint());
}

#[tokio::test]
async fn a_re_test_reports_the_recorded_state_and_an_update_forgets_the_connection() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;

    // A refused sign-in leaves the Computer unreachable in this process.
    let failed = fixture
        .command(fixture.probe_call(
            Some(view.id),
            Some(SshAuthInput::Password {
                password: "wrong-password".to_owned(),
            }),
            None,
        ))
        .await
        .unwrap();
    let failed = probe_result(failed);
    assert!(failed.reachable);
    assert!(!failed.auth_ok);
    assert_eq!(
        fixture.space.plane.ssh.status(view.id),
        SshStatus::Unreachable("authentication failed for user tester".to_owned())
    );
    let listed = fixture.list().await;
    assert_eq!(
        listed[0].ssh_status,
        Some(SshStatus::Unreachable(
            "authentication failed for user tester".to_owned()
        ))
    );
    assert!(!listed[0].online);

    // The stored settings and sealed credential re-test without the caller
    // repeating either.
    let retested = probe_result(
        fixture
            .command(fixture.probe_call(Some(view.id), None, None))
            .await
            .unwrap(),
    );
    assert!(retested.auth_ok, "{retested:?}");
    assert_eq!(fixture.space.plane.ssh.status(view.id), SshStatus::Ready);

    // A changed address without a confirmed host key is refused.
    let error = refused(
        fixture
            .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
                host: Some("build.example.com".to_owned()),
                ..Fixture::update(view.id)
            }))
            .await,
    );
    assert_eq!(
        error.message(),
        "the host or port changed; confirm the new host key fingerprint"
    );

    // An open setting changes the record; the next action dials again.
    let outcome = fixture
        .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            read_only: Some(true),
            ..Fixture::update(view.id)
        }))
        .await
        .unwrap();
    let updated: ComputerView = serde_json::from_value(outcome.result).unwrap();
    assert!(updated.ssh.as_ref().unwrap().read_only);
    assert_eq!(updated.ssh_status, Some(SshStatus::Ready));
    assert!(updated.online);
    assert_eq!(fixture.space.plane.ssh.status(view.id), SshStatus::Ready);

    // An empty workspace clears the recorded default remote directory.
    let outcome = fixture
        .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            working_dir: Some("  ".to_owned()),
            ..Fixture::update(view.id)
        }))
        .await
        .unwrap();
    let updated: ComputerView = serde_json::from_value(outcome.result).unwrap();
    assert_eq!(updated.working_dir, "");

    // Changing nothing is refused like the neighbouring commands.
    let error = refused(
        fixture
            .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
                working_dir: Some(String::new()),
                ..Fixture::update(view.id)
            }))
            .await,
    );
    assert!(
        error.message().contains("already has those settings"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn moving_an_ssh_endpoint_resets_an_allowed_policy_to_ask_every() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let other = MockSshServer::start().await;

    let allowed = fixture
        .command(CommandCall::ComputerExecutionPolicySet {
            computer: view.id,
            policy: LocalExecutionPolicy::Allow,
        })
        .await
        .unwrap();
    assert_eq!(allowed.result["execution_policy"], "allow");

    // A changed port and host key move the Computer to another host; the
    // owner's earlier consent does not travel with the settings.
    let command_id = Id::new();
    let context = fixture.space.context();
    let update = || {
        CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            port: Some(other.port()),
            host_key_fingerprint: Some(other.fingerprint().to_owned()),
            ..Fixture::update(view.id)
        })
    };
    let outcome = execute(&context, &fixture.owner, &session(), command_id, update())
        .await
        .unwrap();
    let updated: ComputerView = serde_json::from_value(outcome.result.clone()).unwrap();
    assert_eq!(
        updated.execution_policy,
        Some(LocalExecutionPolicy::AskEvery),
        "the answer names the policy the next action will obey"
    );
    let kinds: Vec<EventKind> = outcome.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::ComputerUpdated,
            EventKind::LocalExecutionPolicySet
        ]
    );
    let reset = outcome
        .events
        .iter()
        .find(|event| event.kind == EventKind::LocalExecutionPolicySet)
        .unwrap();
    assert_eq!(reset.author, Author::User(fixture.owner.id));
    assert_eq!(reset.data["policy"], json!("ask_every"));
    assert_eq!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&view.id)
            .unwrap()
            .execution_policy,
        Some(LocalExecutionPolicy::AskEvery)
    );
    let listed = fixture.list().await;
    assert_eq!(
        listed
            .iter()
            .find(|known| known.id == view.id)
            .unwrap()
            .execution_policy,
        Some(LocalExecutionPolicy::AskEvery)
    );

    // Replaying the same command appends no second reset.
    let replay = execute(&context, &fixture.owner, &session(), command_id, update())
        .await
        .unwrap();
    assert_eq!(replay.result, outcome.result);
    assert!(replay.events.is_empty());
    let events = fixture
        .space
        .plane
        .store
        .record()
        .events_from(neha::seq::Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::LocalExecutionPolicySet)
            .count(),
        2,
        "only the owner's Allow and the single automatic reset are recorded"
    );
}

#[tokio::test]
async fn ssh_updates_reset_only_for_endpoint_changes_and_skip_a_redundant_reset() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let other = MockSshServer::start().await;

    // A fresh SSH Computer already asks every time, so moving it writes only
    // the settings change.
    let moved = fixture
        .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            port: Some(other.port()),
            host_key_fingerprint: Some(other.fingerprint().to_owned()),
            ..Fixture::update(view.id)
        }))
        .await
        .unwrap();
    assert!(
        moved
            .events
            .iter()
            .all(|event| event.kind != EventKind::LocalExecutionPolicySet),
        "an SSH Computer that already asks every time records no reset"
    );
    assert_eq!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&view.id)
            .unwrap()
            .execution_policy,
        None,
        "the default policy stays unrecorded"
    );

    // Changing the sign-in account also resets the trust, up to a new Allow.
    fixture
        .command(CommandCall::ComputerExecutionPolicySet {
            computer: view.id,
            policy: LocalExecutionPolicy::Allow,
        })
        .await
        .unwrap();
    let renamed_user = fixture
        .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            username: Some("deploy".to_owned()),
            ..Fixture::update(view.id)
        }))
        .await
        .unwrap();
    assert_eq!(renamed_user.result["execution_policy"], "ask_every");
    let kinds: Vec<EventKind> = renamed_user.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EventKind::ComputerUpdated,
            EventKind::LocalExecutionPolicySet
        ]
    );

    // A setting outside host, port, account, and host key keeps the policy.
    fixture
        .command(CommandCall::ComputerExecutionPolicySet {
            computer: view.id,
            policy: LocalExecutionPolicy::Allow,
        })
        .await
        .unwrap();
    let read_only = fixture
        .command(CommandCall::ComputerSshUpdate(ComputerSshUpdate {
            read_only: Some(true),
            ..Fixture::update(view.id)
        }))
        .await
        .unwrap();
    assert_eq!(read_only.result["execution_policy"], "allow");
    assert!(
        read_only
            .events
            .iter()
            .all(|event| event.kind != EventKind::LocalExecutionPolicySet),
        "a non-endpoint setting keeps the owner's policy"
    );
    assert_eq!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&view.id)
            .unwrap()
            .execution_policy,
        Some(LocalExecutionPolicy::Allow)
    );
}

#[tokio::test]
async fn a_grant_reaches_an_ssh_computer_but_not_a_hosted_one() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let home = Id::new();
    let hosted = Id::new();
    let bot = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "ssh-grant-setup",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "computer": home,
                        "owner": fixture.owner.id,
                        "kind": "local",
                        "workspace": "/tmp/home",
                        "name": "Home",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "computer": hosted,
                        "owner": fixture.owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/hosted",
                        "name": "Worker",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "bot": bot,
                        "owner": fixture.owner.id,
                        "name": "Scout",
                        "computer": home,
                        "chat": Id::new(),
                    }),
                ),
            ],
            json!({"owner": fixture.owner.id}),
        )
        .await;

    let granted = fixture
        .command(CommandCall::ComputerGrantAdd {
            computer: view.id,
            bot,
        })
        .await
        .unwrap();
    assert_eq!(granted.result["computer"]["id"], view.id.to_string());
    assert!(
        fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .has_computer_grant(view.id, bot)
    );

    let error = refused(
        fixture
            .command(CommandCall::ComputerGrantAdd {
                computer: hosted,
                bot,
            })
            .await,
    );
    assert!(
        error
            .message()
            .contains("only a Local Computer or an SSH Computer can be granted"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn deleting_an_ssh_computer_removes_its_record_and_credential() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    assert!(
        fixture
            .space
            .plane
            .secrets
            .ssh_credential(view.id)
            .await
            .unwrap()
            .is_some()
    );

    let outcome = fixture
        .command(CommandCall::ComputerDelete { computer: view.id })
        .await
        .unwrap();
    assert_eq!(outcome.result["computer"], view.id.to_string());
    assert_eq!(outcome.result["owner"], fixture.owner.id.to_string());
    assert!(
        fixture
            .space
            .plane
            .secrets
            .ssh_credential(view.id)
            .await
            .unwrap()
            .is_none(),
        "the credential goes with the record"
    );
    assert!(
        !fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .contains_key(&view.id)
    );
    assert!(fixture.list().await.is_empty());
}

#[tokio::test]
async fn an_ssh_computer_with_a_home_bot_or_grant_cannot_be_deleted() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let home = Id::new();
    let bot = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "ssh-delete-setup",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "computer": home,
                        "owner": fixture.owner.id,
                        "kind": "local",
                        "workspace": "/tmp/home",
                        "name": "Home",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "bot": bot,
                        "owner": fixture.owner.id,
                        "name": "Scout",
                        "computer": home,
                        "chat": Id::new(),
                    }),
                ),
            ],
            json!({"owner": fixture.owner.id}),
        )
        .await;

    // A Grant makes the Computer reachable to a Bot, so the deletion waits.
    fixture
        .command(CommandCall::ComputerGrantAdd {
            computer: view.id,
            bot,
        })
        .await
        .unwrap();
    let error = refused(
        fixture
            .command(CommandCall::ComputerDelete { computer: view.id })
            .await,
    );
    assert!(
        error.message().contains("revoke the Bot's Computer Grant"),
        "{}",
        error.message()
    );
    fixture
        .command(CommandCall::ComputerGrantRemove {
            computer: view.id,
            bot,
        })
        .await
        .unwrap();

    // A Bot living on the Computer keeps it too.
    let resident = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "ssh-resident",
            vec![EventDraft::new(
                EventKind::BotCreated,
                Author::User(fixture.owner.id),
                json!({
                    "bot": resident,
                    "owner": fixture.owner.id,
                    "name": "Builder",
                    "computer": view.id,
                    "chat": Id::new(),
                }),
            )],
            json!({"owner": fixture.owner.id}),
        )
        .await;
    let error = refused(
        fixture
            .command(CommandCall::ComputerDelete { computer: view.id })
            .await,
    );
    assert!(
        error.message().contains("move its Bots off the Computer"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn an_active_home_run_blocks_delete_after_its_bot_moves_away() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let local = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let command = Id::new();
    let run = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "ssh-active-home-run",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "computer": local,
                        "owner": fixture.owner.id,
                        "kind": "local",
                        "workspace": "/tmp/local",
                        "name": "Laptop",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "bot": bot,
                        "owner": fixture.owner.id,
                        "name": "Builder",
                        "computer": view.id,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(fixture.owner.id),
                    json!({"chat": chat, "owner": fixture.owner.id, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(fixture.owner.id),
                    json!({"message": message, "chat": chat, "text": "build", "run": run}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": message}),
                )
                .acting(fixture.owner.id),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": message}),
                )
                .acting(fixture.owner.id),
            ],
            json!({"owner": fixture.owner.id}),
        )
        .await;
    fixture
        .command(CommandCall::BotMove {
            bot,
            computer: local,
        })
        .await
        .expect("the Bot moves off the SSH Computer");
    let error = refused(
        fixture
            .command(CommandCall::ComputerDelete { computer: view.id })
            .await,
    );
    assert!(
        error.message().contains("a Run is acting on this Computer"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn a_departing_members_ssh_computer_and_credential_are_removed() {
    let fixture = Fixture::open().await;
    let member = account(false);
    fixture
        .space
        .record(
            Id::new(),
            "ssh-departing-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({"display_name": "Eve", "is_admin": false}),
            )],
            json!({"user": member.id}),
        )
        .await;
    let outcome = fixture
        .command_as(&member, fixture.create_call("Eve's Box"))
        .await
        .unwrap();
    let view: ComputerView = serde_json::from_value(outcome.result).unwrap();

    let context = fixture.space.context();
    computer_delete_for_member_leave(
        &context,
        &member,
        Id::new(),
        "ssh-leave".to_owned(),
        view.id,
    )
    .await
    .unwrap();

    assert!(
        fixture
            .space
            .plane
            .secrets
            .ssh_credential(view.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !fixture
            .space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .contains_key(&view.id)
    );
}

#[tokio::test]
async fn a_member_reading_a_shared_bot_learns_nothing_about_the_ssh_endpoint() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let member = account(false);
    let bot = Id::new();
    fixture
        .space
        .record(
            Id::new(),
            "ssh-shared-bot",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member.id),
                    json!({"display_name": "Eve", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(fixture.owner.id),
                    json!({
                        "bot": bot,
                        "owner": fixture.owner.id,
                        "name": "Scout",
                        "computer": view.id,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(fixture.owner.id),
                    json!({"bot": bot, "access": {"kind": "everyone"}}),
                ),
            ],
            json!({"owner": fixture.owner.id}),
        )
        .await;

    let shown = fixture
        .command_as(&member, CommandCall::BotShow { bot })
        .await
        .unwrap();
    let computer = &shown.result["computer"];
    assert!(computer.get("ssh").is_none(), "{computer}");
    assert_eq!(computer["ssh_status"], "ready");
    assert_eq!(computer["working_dir"], "");
    let text = computer.to_string();
    assert!(!text.contains("127.0.0.1"), "{text}");
    assert!(!text.contains("tester"), "{text}");
    assert!(!text.contains(fixture.server.fingerprint()), "{text}");

    // A failed attempt reaches the member as a coarse state; the owner still
    // reads why it failed.
    let failed = probe_result(
        fixture
            .command(fixture.probe_call(
                Some(view.id),
                Some(SshAuthInput::Password {
                    password: "wrong-password".to_owned(),
                }),
                None,
            ))
            .await
            .unwrap(),
    );
    assert!(!failed.auth_ok);
    let shown = fixture
        .command_as(&member, CommandCall::BotShow { bot })
        .await
        .unwrap();
    assert_eq!(
        shown.result["computer"]["ssh_status"],
        json!({"unreachable": "the host could not be reached"})
    );
    let shown = fixture.command(CommandCall::BotShow { bot }).await.unwrap();
    assert_eq!(shown.result["computer"]["ssh"]["host"], "127.0.0.1");
    assert_eq!(
        shown.result["computer"]["ssh_status"],
        json!({"unreachable": "authentication failed for user tester"})
    );
}

/// Polls one future through the scheduler without letting it finish.
///
/// A future that waits for a change barrier another future holds stays pending
/// for as many polls as the test gives it; one that does not would finish here.
async fn assert_still_waiting<F>(mut future: Pin<&mut F>, label: &str)
where
    F: std::future::Future,
{
    for _ in 0..64 {
        tokio::select! {
            _ = future.as_mut() => {
                panic!("{label} completed while it should have waited for the change barrier")
            }
            _ = tokio::task::yield_now() => {}
        }
    }
}

/// An update that changes the host, the pin, and the password of one Computer.
fn endpoint_update(computer: Id, other: &MockSshServer) -> CommandCall {
    CommandCall::ComputerSshUpdate(ComputerSshUpdate {
        host: Some("127.0.0.1".to_owned()),
        port: Some(other.port()),
        host_key_fingerprint: Some(other.fingerprint().to_owned()),
        auth: Some(SshAuthInput::Password {
            password: other.password().to_owned(),
        }),
        ..Fixture::update(computer)
    })
}

#[tokio::test]
async fn a_probe_sends_only_the_credential_its_snapshot_held() {
    let auth_gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        auth_gate: Some(Arc::clone(&auth_gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::open_with(server).await;
    let view = fixture.create("Build Box").await;
    let computer = view.id;
    // The saved credential the probe will use. It does not sign in, so a
    // status recorded from the probe is distinguishable from the update's.
    let old_password = "stale-saved-password";
    fixture
        .space
        .plane
        .secrets
        .store_ssh_credential_for_test(
            computer,
            &SshSecret::Password {
                password: old_password.to_owned(),
            },
        )
        .await
        .unwrap();
    let other = MockSshServer::start().await;

    // The probe pauses after it cloned the saved settings and before it reads
    // the saved credential: the interleaving an update used to slip into.
    let (probe_reached, probe_release) = pause_ssh_probe_before_credential_for_test(computer);
    let context = fixture.space.context();
    let probe_session = session();
    let mut probe = Box::pin(execute(
        &context,
        &fixture.owner,
        &probe_session,
        Id::new(),
        fixture.probe_call(Some(computer), None, None),
    ));
    tokio::select! {
        _ = probe_reached.notified() => {}
        _ = probe.as_mut() => panic!("the probe finished before the test paused it"),
    }

    // The update moves the Computer to another host with another credential.
    // It holds the change barrier before its eviction, so it cannot land while
    // the probe's snapshot is still being read.
    let update_session = session();
    let mut update = Box::pin(execute(
        &context,
        &fixture.owner,
        &update_session,
        Id::new(),
        endpoint_update(computer, &other),
    ));
    assert_still_waiting(update.as_mut(), "an SSH Computer update").await;
    probe_release.notify_one();

    // The probe resumes with the old credential, reaches the held sign-in, and
    // the update then lands: the new host, pin, and password are recorded and
    // the generation moves before the probe records anything.
    tokio::select! {
        _ = auth_gate.wait_entered() => {}
        _ = probe.as_mut() => panic!("the probe finished before its sign-in was held"),
    }
    update
        .await
        .expect("the update commits once the snapshot is released");
    auth_gate.release();
    let probe = probe_result(probe.await.expect("the probe answers"));
    assert!(probe.reachable, "{probe:?}");
    assert!(!probe.auth_ok, "{probe:?}");
    assert_eq!(
        probe.error.as_deref(),
        Some("authentication failed for user tester")
    );

    // The old host saw only the credential the snapshot named; the credential
    // that belongs to the new host never reached it.
    assert_eq!(
        fixture.server.passwords(),
        vec![old_password.to_owned()],
        "the old host receives the old credential and nothing else"
    );
    assert!(
        !fixture
            .server
            .passwords()
            .contains(&other.password().to_owned()),
        "the new credential is never sent to the old host"
    );
    assert_eq!(
        other.authentications(),
        0,
        "the update's host key check sends no credential"
    );

    // The probe's result describes the settings before the change, so it must
    // not overwrite the status the change left behind.
    assert_eq!(fixture.space.plane.ssh.status(computer), SshStatus::Ready);
    let listed = fixture.list().await;
    assert_eq!(
        listed[0].ssh.as_ref().map(|ssh| ssh.port),
        Some(other.port()),
        "the update is recorded"
    );
}

#[tokio::test]
async fn a_runtime_snapshot_waits_for_a_change_to_land() {
    let fixture = Fixture::open().await;
    let view = fixture.create("Build Box").await;
    let computer = view.id;
    let other = MockSshServer::start().await;
    let update_command = Id::new();
    let (update_reached, update_release) = pause_ssh_update_before_append_for_test(update_command);
    let context = fixture.space.context();
    let update_session = session();
    let mut update = Box::pin(execute(
        &context,
        &fixture.owner,
        &update_session,
        update_command,
        endpoint_update(computer, &other),
    ));
    // The update holds the change barrier with the connection already evicted
    // and the new settings not yet appended: the window a snapshot used to
    // read old settings with a new generation.
    tokio::select! {
        _ = update_reached.notified() => {}
        _ = update.as_mut() => panic!("the update finished before its append pause"),
    }

    let pool = Arc::clone(&fixture.space.plane.ssh);
    let state = &fixture.space.state;
    let mut snapshot = Box::pin(crate::commands::runs::ssh_runtime(
        pool,
        state,
        computer,
        None,
        Duration::from_secs(10),
    ));
    assert_still_waiting(snapshot.as_mut(), "a runtime snapshot").await;

    update_release.notify_one();
    let (update_outcome, snapshot) = tokio::join!(update, snapshot);
    update_outcome.expect("the update commits");
    let (runtime, generation) = snapshot.expect("the snapshot succeeds");
    assert_eq!(
        generation, 1,
        "the snapshot takes the generation the update landed"
    );
    assert_eq!(fixture.space.plane.ssh.generation(computer), 1);
    assert!(
        runtime.stale_reason().is_none(),
        "the snapshot and the current generation agree"
    );

    // The runtime acts on the new host, not the one it would have snapshotted
    // from the window before the append.
    let old_connections = fixture.server.connections();
    let new_connections = other.connections();
    let result = runtime
        .execute_screen(
            neha_computer::Action::Shell {
                command: "printf after".to_owned(),
            },
            None,
        )
        .await;
    assert_eq!(
        result.status,
        neha_computer::ActionStatus::Succeeded,
        "{result:?}"
    );
    assert_eq!(
        fixture.server.connections(),
        old_connections,
        "the old host is never dialed"
    );
    assert_eq!(
        other.connections(),
        new_connections + 1,
        "the action dials the new host"
    );
}

#[tokio::test]
async fn a_confirmed_host_key_that_matches_keeps_the_original_reason() {
    // The handshake presents the pinned key, then the host stalls the `none`
    // authentication a create check asks for. The check must report that
    // timeout, not claim the host presented another key.
    let gate = StallGate::new();
    let fixture = Fixture::open_with(
        MockSshServer::start_with(MockHooks {
            auth_none_gate: Some(Arc::clone(&gate)),
            ..MockHooks::default()
        })
        .await,
    )
    .await;
    let pool = neha_ssh::SshPool::with_timeouts_for_test(
        fixture.space.plane.secrets.clone(),
        neha_ssh::SshEgress::private_for_test(),
        Duration::from_secs(5),
        Duration::from_millis(300),
    );
    let context = crate::commands::CommandContext {
        ssh: &pool,
        ..fixture.space.context()
    };
    let error = refused(
        execute(
            &context,
            &fixture.owner,
            &session(),
            Id::new(),
            fixture.create_call("Build Box"),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error
            .message()
            .contains("the host did not finish signing in within 0.3s"),
        "the original reason is kept: {}",
        error.message()
    );
    assert!(
        !error.message().contains("presented"),
        "a matching fingerprint is not reported as a mismatch: {}",
        error.message()
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
            .await
            .is_ok(),
        "the timeout fired while the host held the sign-in"
    );
    assert!(
        fixture.list().await.is_empty(),
        "the unconfirmed Computer is not recorded"
    );
}

#[tokio::test]
async fn a_relative_workspace_is_refused_and_an_absolute_one_is_recorded() {
    let fixture = Fixture::open().await;
    let mut relative = fixture.create_arguments(
        "Build Box",
        "127.0.0.1",
        fixture.server.port(),
        fixture.server.fingerprint(),
    );
    relative.working_dir = Some("relative/dir".to_owned());
    let connections = fixture.server.connections();
    let error = refused(
        fixture
            .command(CommandCall::ComputerSshCreate(relative))
            .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        error.message(),
        "the default remote directory must be an absolute path"
    );
    assert_eq!(
        fixture.server.connections(),
        connections,
        "a refused path never dials the host"
    );
    assert!(
        fixture.list().await.is_empty(),
        "the invalid Computer is not recorded"
    );

    for (workspace, expected) in [
        (
            "/srv/../etc",
            "the default remote directory cannot contain `..`",
        ),
        (
            "/srv/line\nbreak",
            "the default remote directory cannot contain control characters",
        ),
        (
            "/srv\u{1b}[31m",
            "the default remote directory cannot contain control characters",
        ),
        (
            &format!("/{}", "a".repeat(4096)),
            "the default remote directory must be at most 4096 bytes",
        ),
    ] {
        let mut invalid = fixture.create_arguments(
            "Build Box",
            "127.0.0.1",
            fixture.server.port(),
            fixture.server.fingerprint(),
        );
        invalid.working_dir = Some(workspace.to_owned());
        let error = refused(
            fixture
                .command(CommandCall::ComputerSshCreate(invalid))
                .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(error.message(), expected);
        assert_eq!(fixture.server.connections(), connections);
        assert!(fixture.list().await.is_empty());
    }

    let absolute = fixture.create("Build Box").await;
    assert_eq!(absolute.working_dir, "/srv");

    // An update refuses a relative path too and keeps the recorded directory.
    let mut update = Fixture::update(absolute.id);
    update.working_dir = Some("relative".to_owned());
    let error = refused(
        fixture
            .command(CommandCall::ComputerSshUpdate(update))
            .await,
    );
    assert_eq!(
        error.message(),
        "the default remote directory must be an absolute path"
    );
    let shown = fixture.list().await;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].working_dir, "/srv");

    // An absolute update still lands.
    let mut moved = Fixture::update(absolute.id);
    moved.working_dir = Some("/opt/build".to_owned());
    fixture
        .command(CommandCall::ComputerSshUpdate(moved))
        .await
        .unwrap();
    let shown = fixture.list().await;
    assert_eq!(shown[0].working_dir, "/opt/build");
}
