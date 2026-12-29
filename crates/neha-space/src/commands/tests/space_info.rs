//! The Space summary shared by the `space_info` tool and `neha space info`.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::json;

use super::super::fixtures::TestSpace;
use super::super::{authority::is_solo_local, space_info::space_info};
use super::test_support::{pending, vault_recorder_space};
use crate::config::{DeploymentMode, SpaceConfig};
use neha_ssh::{SshEgress, SshPool};

/// Records `count` Users joining the Space with the given role.
async fn seed_members(space: &TestSpace, count: usize, is_admin: bool) {
    let drafts = (0..count)
        .map(|index| {
            let user = Id::new();
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(user),
                json!({"display_name": format!("User {index}"), "is_admin": is_admin}),
            )
        })
        .collect();
    space
        .record(Id::new(), "seed-space-info-members", drafts, json!({}))
        .await;
}

/// Records one User joining the Space and returns their id.
async fn seed_member(space: &TestSpace, display_name: &str, is_admin: bool) -> Id {
    let user = Id::new();
    space
        .record(
            Id::new(),
            "seed-space-info-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(user),
                json!({"display_name": display_name, "is_admin": is_admin}),
            )],
            json!({}),
        )
        .await;
    user
}

#[tokio::test]
async fn the_space_reports_its_name_origin_and_supported_computers() {
    let space = TestSpace::open().await;
    let info = space_info(&space.context().accounts_env()).await.unwrap();
    assert_eq!(info.name, None, "the fixture directory names no Space");
    assert_eq!(
        info.origin, "http://neha-test.localhost:8080",
        "without an external origin the browser origin is the answer"
    );
    assert!(info.computers.hosted);
    assert!(info.computers.local);
    assert!(info.computers.ssh.available);
    assert!(!info.computers.ssh.public_hosts_only);
    assert_eq!(info.computers.ssh.refusal_reason, None);
    assert_eq!(info.deployment_mode, Some(DeploymentMode::Local));
    assert!(
        info.solo_local,
        "a Local Space with no Users is a personal edition"
    );
    assert_eq!(
        serde_json::to_value(&info).unwrap(),
        json!({
            "name": null,
            "origin": "http://neha-test.localhost:8080",
            "computers": {
                "hosted": true,
                "local": true,
                "ssh": {
                    "available": true,
                    "public_hosts_only": false,
                    "refusal_reason": null,
                },
            },
            "deployment_mode": "local",
            "solo_local": true,
        })
    );
}

#[tokio::test]
async fn a_local_space_stops_being_solo_local_once_a_second_member_joins() {
    let space = TestSpace::open().await;
    seed_members(&space, 1, true).await;
    let info = space_info(&space.context().accounts_env()).await.unwrap();
    assert_eq!(info.deployment_mode, Some(DeploymentMode::Local));
    assert!(
        info.solo_local,
        "a Local Space with one member runs for one person"
    );
    let value = serde_json::to_value(&info).unwrap();
    assert_eq!(value["deployment_mode"], "local");
    assert_eq!(value["solo_local"], true);

    seed_members(&space, 1, false).await;
    let info = space_info(&space.context().accounts_env()).await.unwrap();
    assert_eq!(info.deployment_mode, Some(DeploymentMode::Local));
    assert!(
        !info.solo_local,
        "a Local Space with two members keeps collaboration"
    );
    let value = serde_json::to_value(&info).unwrap();
    assert_eq!(value["deployment_mode"], "local");
    assert!(
        value.get("solo_local").is_none(),
        "a false solo_local is omitted from the wire: {value}"
    );
}

#[tokio::test]
async fn a_member_leaving_restores_solo_local() {
    let space = TestSpace::open().await;
    let owner = seed_member(&space, "Owner", true).await;
    let member = seed_member(&space, "Member", false).await;
    assert!(
        !space_info(&space.context().accounts_env())
            .await
            .unwrap()
            .solo_local,
        "two members keep collaboration"
    );
    assert!(!space.plane.solo_local());
    space
        .record(
            Id::new(),
            "member-leaves-space-info",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            )],
            json!({}),
        )
        .await;
    let info = space_info(&space.context().accounts_env()).await.unwrap();
    assert!(
        info.solo_local,
        "the remaining owner is solo again after the second member leaves"
    );
    assert_eq!(serde_json::to_value(&info).unwrap()["solo_local"], true);
    assert!(space.plane.solo_local());
}

#[tokio::test]
async fn the_solo_local_rule_needs_a_local_deployment_and_at_most_one_member() {
    let space = TestSpace::open().await;
    seed_members(&space, 1, true).await;
    {
        let state = space.plane.state.read().unwrap();
        assert!(is_solo_local(DeploymentMode::Local, &state));
        assert!(!is_solo_local(DeploymentMode::Standalone, &state));
        assert!(!is_solo_local(DeploymentMode::Cluster, &state));
    }
    assert!(space.plane.solo_local());
    seed_members(&space, 1, false).await;
    {
        let state = space.plane.state.read().unwrap();
        assert!(!is_solo_local(DeploymentMode::Local, &state));
    }
    assert!(!space.plane.solo_local());
}

#[tokio::test]
async fn a_server_deployment_reports_its_mode_and_is_never_solo_local() {
    let space = TestSpace::open().await;
    seed_members(&space, 1, true).await;
    for deployment in [DeploymentMode::Standalone, DeploymentMode::Cluster] {
        let context = space.context_builder().deployment(deployment).build();
        let context = context.accounts_env();
        let info = space_info(&context).await.unwrap();
        assert_eq!(info.deployment_mode, Some(deployment));
        assert!(
            !info.solo_local,
            "a {deployment} deployment is never a personal edition"
        );
        let value = serde_json::to_value(&info).unwrap();
        assert_eq!(value["deployment_mode"], deployment.as_str());
        assert!(value.get("solo_local").is_none());
    }
}

#[tokio::test]
async fn a_public_only_deployment_reports_public_ssh_hosts_only() {
    let mut space = TestSpace::open().await;
    space.update_config(|config| config.policy.security.allow_private_endpoints = false);
    let info = space_info(&space.context().accounts_env()).await.unwrap();
    assert!(info.computers.ssh.public_hosts_only);
    assert!(
        info.computers.ssh.available,
        "a host policy is not a refusal to dial"
    );
    assert_eq!(info.computers.ssh.refusal_reason, None);
}

#[tokio::test]
async fn a_delegated_outbound_proxy_refuses_ssh_with_its_reason() {
    let space = TestSpace::open().await;
    let mut config = SpaceConfig::default();
    config.policy.security.outbound_proxy = Some("http://proxy.example.com:8080".into());
    let ssh = SshPool::new(
        space.plane.secrets.clone(),
        SshEgress::of(&config.policy.security),
    );
    let context = space.context_builder().config(&config).ssh(&ssh).build();
    let context = context.accounts_env();
    let info = space_info(&context).await.unwrap();
    assert!(!info.computers.ssh.available);
    assert!(
        !info.computers.ssh.public_hosts_only,
        "the proxy refusal is independent of the private-endpoint policy"
    );
    let reason = info
        .computers
        .ssh
        .refusal_reason
        .expect("a refused dial explains itself");
    assert!(
        reason.contains("routes tenant egress through an HTTP proxy"),
        "{reason}"
    );
}

#[tokio::test]
async fn the_external_origin_wins_over_the_browser_origin() {
    let space = TestSpace::open().await;
    let context = space
        .context_builder()
        .external_origin(Some("https://space.example.com/".to_owned()))
        .build();
    assert_eq!(
        space_info(&context.accounts_env()).await.unwrap().origin,
        "https://space.example.com",
        "the authoritative external origin loses its trailing slash"
    );
    assert_eq!(
        space_info(&space.context().accounts_env())
            .await
            .unwrap()
            .origin,
        "http://neha-test.localhost:8080"
    );
}

#[tokio::test]
async fn hosted_support_follows_the_hosted_backend() {
    let space = TestSpace::open().await;
    assert!(
        !space_info(&space.context_without_hosted_backend().accounts_env())
            .await
            .unwrap()
            .computers
            .hosted,
        "a Space without a Hosted backend offers no Hosted Computer"
    );
    let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(1),
    ))
    .unwrap();
    assert!(
        space_info(&space.context_with_worker(&worker).accounts_env())
            .await
            .unwrap()
            .computers
            .hosted,
        "a worker-backed Space offers a Hosted Computer"
    );
}

#[tokio::test]
async fn the_management_tool_reads_the_same_summary() {
    let (space, owner, bot, chat, run) = vault_recorder_space().await;
    let request = {
        let state = space.plane.state.read().unwrap();
        pending(&state, bot, chat, owner)
    };
    let log = neha_bot::run::RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: request.access,
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: neha_bot::run::PromptParts {
            bot_name: request.bot.name.clone(),
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    let answer = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::Info,
    )
    .await
    .expect("space_info is served without approval");
    let expected =
        serde_json::to_value(space_info(&space.context().accounts_env()).await.unwrap()).unwrap();
    assert_eq!(
        answer, expected,
        "the management read path and the command share one builder"
    );
}

#[tokio::test]
async fn space_settings_publishes_authoritative_solo_local() {
    let space = TestSpace::open().await;
    seed_members(&space, 1, true).await;

    let solo = super::super::accounts::space_settings(&space.context().accounts_env(), None)
        .await
        .unwrap();
    assert_eq!(solo.result["hosted"], json!(false));
    assert_eq!(solo.result["solo_local"], json!(true));

    for deployment in [DeploymentMode::Standalone, DeploymentMode::Cluster] {
        let context = space.context_builder().deployment(deployment).build();
        let context = context.accounts_env();
        let hosted = super::super::accounts::space_settings(&context, None)
            .await
            .unwrap();
        assert_eq!(hosted.result["hosted"], json!(true));
        assert_eq!(hosted.result["solo_local"], json!(false));
    }

    seed_members(&space, 1, false).await;
    let shared_local =
        super::super::accounts::space_settings(&space.context().accounts_env(), None)
            .await
            .unwrap();
    assert_eq!(shared_local.result["hosted"], json!(false));
    assert_eq!(shared_local.result["solo_local"], json!(false));
}
