//! The Space summary shared by the `space_info` tool and `neha space info`.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use serde_json::json;

use super::super::CommandContext;
use super::super::fixtures::TestSpace;
use super::super::space_info::space_info;
use super::test_support::{pending, vault_recorder_space};
use crate::config::SpaceConfig;
use crate::ssh::{SshEgress, SshPool};

#[tokio::test]
async fn the_space_reports_its_name_origin_and_supported_computers() {
    let space = TestSpace::open().await;
    let info = space_info(&space.context()).await;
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
        })
    );
}

#[tokio::test]
async fn a_public_only_deployment_reports_public_ssh_hosts_only() {
    let mut space = TestSpace::open().await;
    space.update_config(|config| config.policy.security.allow_private_endpoints = false);
    let info = space_info(&space.context()).await;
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
    let context = CommandContext {
        config: &config,
        ssh: &ssh,
        ..space.context()
    };
    let info = space_info(&context).await;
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
    let context = CommandContext {
        external_origin: Some("https://space.example.com/".to_owned()),
        ..space.context()
    };
    assert_eq!(
        space_info(&context).await.origin,
        "https://space.example.com",
        "the authoritative external origin loses its trailing slash"
    );
    assert_eq!(
        space_info(&space.context()).await.origin,
        "http://neha-test.localhost:8080"
    );
}

#[tokio::test]
async fn hosted_support_follows_the_hosted_backend() {
    let space = TestSpace::open().await;
    assert!(
        !space_info(&space.context_without_hosted_backend())
            .await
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
        space_info(&space.context_with_worker(&worker))
            .await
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
    let log = crate::bot::run::RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: request.access,
        cards: Arc::new(Mutex::new(HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: crate::bot::run::PromptParts {
            bot_name: request.bot.name.clone(),
            bot,
            chat,
            run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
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
    let expected = serde_json::to_value(space_info(&space.context()).await).unwrap();
    assert_eq!(
        answer, expected,
        "the management read path and the command share one builder"
    );
}
