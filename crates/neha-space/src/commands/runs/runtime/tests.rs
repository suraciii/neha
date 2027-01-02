use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use neha::record::{
    ActionStatus, Author, ComputerSharing, EventDraft, EventKind, RuleEffect, SshAuthKind,
    SshComputerConfig, VaultSaved,
};
use neha::seq::Seq;
use neha::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate, encode_secret_values};
use serde_json::{Value, json};

use super::process::{RecordBackgroundStart, WindowProcessResult};
use super::{
    DIRECT_SSH_DECISION_CHANGED, RedactingRuntime, RunRuntime, background_start_refusal,
    watch_budget_refusal,
};
use crate::commands::fixtures::{TestSpace, ask, bot_view, run_view};
use crate::computer_link::{AccessCapabilities, Answer, ComputerLink, ScreenDeclaration};
use crate::remote::RemoteRuntime;
use neha_bot::run::redaction::process_scrubber;
use neha_bot::run::{McpCatalog, PromptParts, RunLog};
use neha_record::locks::GroupLocks;
use neha_record::state::{AccessView, ActionView, RunStatus, StateCollections as _};
use neha_ssh::{SshRuntime, SshTarget};

mod cross_container;
mod present_task_status;
mod screen;
mod view_card;
mod web_search;
mod widget_card;

#[tokio::test]
async fn web_fetch_refuses_invalid_and_secret_bearing_urls_before_network_access() {
    let directory = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());

    let invalid = runtime
        .web_fetch_call("file:///etc/passwd", None, None)
        .await;
    assert_eq!(invalid.status, neha_computer::ActionStatus::Failed);
    assert!(
        invalid
            .error
            .as_deref()
            .is_some_and(|error| error.contains("http"))
    );

    let secret = "vault-secret-sentinel";
    runtime.secret = Some(secret.to_owned());
    let refused = runtime
        .web_fetch_call(
            "https://example.com/?key=vault%2Dsecret%2Dsentinel",
            None,
            None,
        )
        .await;
    assert_eq!(refused.status, neha_computer::ActionStatus::Failed);
    assert!(
        refused
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Vault secret") && !error.contains(secret))
    );
}

#[tokio::test]
async fn list_computers_reports_a_locked_windows_desktop_and_recovers_after_unlock() {
    let directory = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    {
        let mut state = space.state.write().unwrap();
        state.insert_labs_override(
            (
                neha::flags::LabsScope::User,
                Some(owner),
                "local_app_control".to_owned(),
            ),
            neha_record::state::LabsOverrideRecord {
                enabled: true,
                updated_seq: 1,
            },
        );
        state.insert_attended_run(run);
    }
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let link = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            os: Some(neha_computer::channel::PlatformOs::Windows),
            permissions: vec![neha_computer::channel::PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let groups = GroupLocks::default();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());

    let listed = runtime.list_computers();
    assert_eq!(listed.status, neha_computer::ActionStatus::Succeeded);
    let json: Value = serde_json::from_str(&listed.output.text).unwrap();
    let entry = json["computers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(computer))
        .expect("the Windows Computer is listed");
    assert_eq!(entry["capabilities"]["app_control"], json!(false));
    assert_eq!(
        entry["capabilities"]["app_control_reason"],
        json!("desktop_locked")
    );

    space.plane.links.update_permissions(
        &link,
        vec![neha_computer::channel::PlatformPermission {
            kind: "accessibility".to_owned(),
            state: "granted".to_owned(),
        }],
        None,
    );
    let listed = runtime.list_computers();
    let json: Value = serde_json::from_str(&listed.output.text).unwrap();
    let entry = json["computers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(computer))
        .expect("the Windows Computer is listed");
    assert_eq!(entry["capabilities"]["app_control"], json!(true));
    assert!(
        entry["capabilities"].get("app_control_reason").is_none(),
        "a ready Windows desktop has no unavailable reason"
    );
}

#[tokio::test]
async fn dispatch_refuses_a_locked_windows_desktop_with_the_lock_sentence() {
    let directory = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    {
        let mut state = space.state.write().unwrap();
        state.insert_labs_override(
            (
                neha::flags::LabsScope::User,
                Some(owner),
                "local_app_control".to_owned(),
            ),
            neha_record::state::LabsOverrideRecord {
                enabled: true,
                updated_seq: 1,
            },
        );
        state.insert_attended_run(run);
    }
    let name = space
        .state
        .read()
        .unwrap()
        .computers
        .get(&computer)
        .unwrap()
        .name
        .clone();
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let _link = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            os: Some(neha_computer::channel::PlatformOs::Windows),
            permissions: vec![neha_computer::channel::PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let groups = GroupLocks::default();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());
    let action = neha_computer::Action::Screen {
        command: neha::computer::ScreenCommand::AppWindows { query: None },
    };
    assert_eq!(
        runtime.app_control_denial(&action, computer),
        Some(neha::computer::windows_desktop_locked_refusal(&name))
    );

    // An older Windows daemon that omits `os` is recognized by path style.
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let _legacy_windows = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities {
            path_style: neha::folder::PathStyle::Windows,
            ..AccessCapabilities::SUPPORTED
        },
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            ..ScreenDeclaration::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    assert_eq!(
        runtime.app_control_denial(&action, computer),
        Some(neha::computer::windows_desktop_locked_refusal(&name))
    );

    // macOS and Linux keep the permission-settings dispatch fallback.
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let _macos = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            os: Some(neha_computer::channel::PlatformOs::Macos),
            permissions: vec![neha_computer::channel::PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "denied".to_owned(),
            }],
            ..ScreenDeclaration::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    assert_eq!(
        runtime.app_control_denial(&action, computer),
        Some(neha::computer::APP_PERMISSION_REFUSAL.to_owned())
    );

    // Unlocking lets the same Windows app action pass dispatch.
    let (frames, _outgoing) = tokio::sync::mpsc::channel(8);
    let windows = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            has_app_driver: true,
            os: Some(neha_computer::channel::PlatformOs::Windows),
            ..ScreenDeclaration::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    space.plane.links.update_permissions(
        &windows,
        vec![neha_computer::channel::PlatformPermission {
            kind: "accessibility".to_owned(),
            state: "granted".to_owned(),
        }],
        None,
    );
    assert_eq!(runtime.app_control_denial(&action, computer), None);
}

#[tokio::test]
async fn web_fetch_lets_the_fetcher_judge_a_new_host_in_an_externally_tainted_run() {
    let directory = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    space
        .record(
            Id::new(),
            "web-fetch-taint",
            vec![
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "content": null,
                        "calls": [],
                        "usage": null,
                        "web_activities": [{
                            "kind": "search",
                            "queries": ["outside source"],
                            "sources": [{
                                "title": "Grounded",
                                "url": "https://grounded.example/article",
                                "snippet": null
                            }]
                        }]
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let groups = GroupLocks::default();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());

    let taint =
        neha_bot::run::auto_review::run_taint(&space.plane.store, &space.plane.state, run).await;
    assert!(
        taint.external,
        "the recorded search source makes the Run externally tainted"
    );

    // The RunRecorder's gate already authorized this host, for example through
    // a one-time approval, so the runtime must not refuse a host outside the
    // grounded set again: it hands the fetch to the fetcher with the Run's
    // taint gate. The out-of-range port fails the fetcher's URL validation
    // without touching the network, proving the runtime let the call through.
    let attempted = runtime
        .web_fetch_call("https://ungrounded.example:99999/private", None, None)
        .await;
    assert_eq!(attempted.status, neha_computer::ActionStatus::Failed);
    assert!(
        attempted.error.as_deref().is_some_and(|error| {
            error.contains("web_fetch failed") && !error.contains("one-time approval")
        }),
        "the runtime must not re-decide the approval: {:?}",
        attempted.error
    );
}

#[tokio::test]
async fn web_search_without_a_supply_refuses_and_its_meter_records_one_billable_call() {
    use neha::billing::{CallEstimate, UsageMeter as _};
    use neha::usage::{Usage, UsageCallKind};

    use crate::model::web_search::{ClientSearchSource, ResolvedClientSearch};

    let directory = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());
    runtime.search_model = Some(web_search::non_native_context(&space, owner, bot, run));

    let refused = runtime.web_search_call("current events").await;
    assert_eq!(refused.status, neha_computer::ActionStatus::Failed);
    assert_eq!(
        *refused.usage,
        Usage::default(),
        "a refused search spends no search request"
    );
    assert!(
        refused
            .error
            .as_deref()
            .is_some_and(|error| error.contains("no web search source"))
    );
    assert!(
        space
            .plane
            .store
            .record()
            .usage_records(Some(owner), None, false)
            .await
            .unwrap()
            .is_empty()
    );

    let resolved = ResolvedClientSearch {
        provider: neha::surface::WebSearchProviderKind::DeepSeek,
        base_url: "https://api.deepseek.com".to_owned(),
        api_key: "sk-test".to_owned(),
        provider_id: Id::from_deterministic(0, &[b"space-web-search"]),
        provider_name: "DeepSeek Search".to_owned(),
        scope: neha::usage::ProviderScope::Space,
        price_per_1k_micro_usd: 750_000,
    };
    assert_eq!(
        resolved.source(),
        ClientSearchSource::Dedicated {
            provider: neha::surface::WebSearchProviderKind::DeepSeek,
            scope: neha::usage::ProviderScope::Space,
        }
    );
    let meter = runtime
        .web_search_meter(space.plane.as_ref(), &resolved, false)
        .await;
    let guard = meter
        .begin_attempt(CallEstimate {
            web_search_requests: 1,
            ..CallEstimate::default()
        })
        .await
        .unwrap();
    meter
        .record_attempt(
            1,
            Usage {
                web_search_requests: 1,
                ..Usage::default()
            },
            None,
        )
        .await;
    drop(guard);

    let rows = space
        .plane
        .store
        .record()
        .usage_records(Some(owner), None, false)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].call_kind, UsageCallKind::WebSearch);
    assert_eq!(rows[0].usage.web_search_requests, 1);
    assert_eq!(rows[0].cost_micro_usd, 750);
}

#[tokio::test]
async fn web_search_refuses_a_cooling_explicit_provider_before_any_network_call() {
    let directory = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let base_url = "https://searxng-cooling.example";
    space
        .record(
            Id::new(),
            "web-search-cooling",
            vec![EventDraft::new(
                EventKind::SpaceUpdated,
                Author::User(owner),
                json!({"web_search": {
                    "mode": "auto",
                    "provider": "searxng",
                    "base_url": base_url,
                }}),
            )],
            json!({}),
        )
        .await;
    space.plane.model.record_search_failure(
        neha_model_client::web::SearchBackend::Searxng,
        base_url,
        &neha_model_client::web::WebError::Timeout,
    );
    let groups = GroupLocks::default();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());
    runtime.search_model = Some(web_search::non_native_context(&space, owner, bot, run));

    let refused = runtime.web_search_call("current events").await;
    space
        .plane
        .model
        .clear_search_cooldown(neha_model_client::web::SearchBackend::Searxng, base_url);
    assert_eq!(refused.status, neha_computer::ActionStatus::Failed);
    assert!(
        refused
            .error
            .as_deref()
            .is_some_and(|error| error.contains("cooling down")),
        "the runtime reports the cooldown instead of calling the provider: {:?}",
        refused.error
    );
    assert_eq!(
        *refused.usage,
        neha::usage::Usage::default(),
        "a cooldown refusal spends no search request"
    );
    assert!(
        space
            .plane
            .store
            .record()
            .usage_records(Some(owner), None, false)
            .await
            .unwrap()
            .is_empty()
    );
}

/// One Computer as the live State holds it.
fn computer_view(id: Id, kind: &str) -> neha_record::state::ComputerView {
    neha_record::state::ComputerView {
        id,
        paired: None,
        owner: Id::new(),
        kind: kind.to_owned(),
        online: true,
        working_dir: "/deployment/specific".to_owned(),
        name: kind.to_owned(),
        sharing: ComputerSharing::Exclusive,
        space: false,
        screen_geometry: None,
        screen: true,
        supports_local_viewing: false,
        supports_local_control: false,
        screen_viewers: Some(0),
        app_control: false,
        permissions: Vec::new(),
        mcp_servers: None,
        mcp_error: None,
        asleep: false,
        starting: false,
        queued: None,
        start_failed: None,
        restoring: None,
        awake_since: None,
        draining_reason: None,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        execution_policy: None,
        app_grants: Vec::new(),
        require_foreground_consent: None,
        update_policy: None,
        path_style: neha::folder::PathStyle::Posix,
        sandboxed: Some(true),
        granted_bots: Vec::new(),
        home_bots: Vec::new(),
        ssh: None,
        ssh_status: None,
        update_status: None,
        update_target_version: None,
        update_target_build_id: None,
        update_capability: None,
        missing_capabilities: None,
        update_progress: None,
        max_background_processes: None,
        max_background_processes_pinned: None,
        desktop_auto_install: None,
        desktop_power: None,
    }
}

/// One background-process eligibility check's context.
struct BackgroundEligibility<'a> {
    kind: &'a str,
    origin: neha::record::RunOrigin,
    origin_attended: bool,
    subagent: Option<Id>,
    target_home: bool,
    target_kind: &'a str,
    target_policy: Option<neha::record::LocalExecutionPolicy>,
    grant: bool,
    grant_owner_acting: bool,
    bot_owned_by_acting: bool,
    solo: bool,
    local_run: bool,
    first_use: bool,
}

impl<'a> BackgroundEligibility<'a> {
    /// A main User Run on the Bot's Home Local Computer.
    fn home_local(origin: neha::record::RunOrigin) -> Self {
        Self {
            kind: "local",
            origin,
            origin_attended: false,
            subagent: None,
            target_home: true,
            target_kind: "local",
            target_policy: None,
            grant: false,
            grant_owner_acting: true,
            bot_owned_by_acting: true,
            solo: false,
            local_run: false,
            first_use: false,
        }
    }

    /// A main User Run on a Local Computer granted to the Bot in the owner's
    /// private Chat with a lasting first-use answer.
    fn granted_local() -> Self {
        Self {
            kind: "local",
            origin: neha::record::RunOrigin::User,
            origin_attended: false,
            subagent: None,
            target_home: false,
            target_kind: "local",
            target_policy: None,
            grant: true,
            grant_owner_acting: true,
            bot_owned_by_acting: true,
            solo: true,
            local_run: false,
            first_use: true,
        }
    }
}

/// Builds one Run/Bot/Computer context and asks the eligibility rule.
async fn background_eligibility(request: BackgroundEligibility<'_>) -> Option<String> {
    let BackgroundEligibility {
        kind,
        origin,
        origin_attended,
        subagent,
        target_home,
        target_kind,
        target_policy,
        grant,
        grant_owner_acting,
        bot_owned_by_acting,
        solo,
        local_run,
        first_use,
    } = request;
    let space = TestSpace::open().await;
    let bot_id = Id::new();
    let home = Id::new();
    let granted = Id::new();
    let chat = Id::new();
    let acting = Id::new();
    let owner = Id::new();
    let bot_owner = if bot_owned_by_acting { acting } else { owner };
    let mut bot = bot_view();
    bot.id = bot_id;
    bot.owner = bot_owner;
    bot.computer = home;
    let mut run = run_view(None);
    run.id = Id::new();
    run.chat = chat;
    run.bot = bot_id;
    run.acting = acting;
    run.computer = Some(home);
    run.origin = origin;
    run.origin_attended = origin_attended;
    run.subagent = subagent;
    let target = if target_home { home } else { granted };
    {
        let mut state = space.state.write().unwrap();
        state.bots.insert(bot_id, bot.clone());
        let mut home_view = computer_view(home, kind);
        home_view.owner = acting;
        state.computers.insert(home, home_view);
        let mut granted_view = computer_view(granted, target_kind);
        granted_view.execution_policy = target_policy;
        granted_view.owner = if grant_owner_acting {
            acting
        } else {
            Id::new()
        };
        state.computers.insert(granted, granted_view);
        if grant {
            state.insert_computer_grant((granted, bot_id));
        }
        if solo {
            state.chats.insert(
                chat,
                neha_record::state::ChatView {
                    id: chat,
                    owner: acting,
                    bot: bot_id,
                    status: neha_record::state::ChatStatus::Idle,
                    active_run: None,
                    plan: None,
                    waiting: None,
                    background: None,
                    last_message_preview: None,
                    work_plan: None,
                    work_plan_summary: None,
                },
            );
        }
        state.runs.insert(run.id, run.clone());
        if local_run {
            state.insert_local_run(run.id);
        }
        if first_use {
            state.insert_first_use_allowed((bot_id, acting, target));
        }
    }
    let state = space.state.read().unwrap();
    background_start_refusal(&state, run.id, bot_id, acting, target)
}

/// Every context the plan forbids is refused with a reason the Model can
/// act on, and every allowed one passes.
#[tokio::test]
async fn background_start_eligibility_closes_each_forbidden_context() {
    let user = neha::record::RunOrigin::User;
    // The main Run on the Bot's Home Local Computer may start one.
    let home = background_eligibility(BackgroundEligibility::home_local(user)).await;
    assert_eq!(home, None, "a main Home Local Run is allowed");
    // A Subagent ends with its Run, including its delivery's own turn.
    let mut subagent = BackgroundEligibility::home_local(user);
    subagent.subagent = Some(Id::new());
    let answer = background_eligibility(subagent).await;
    assert!(
        answer
            .as_deref()
            .is_some_and(|reason| reason.contains("Subagent")),
        "{answer:?}"
    );
    // An attended delivery to the main Bot is a real Conversation anchor.
    let mut delivery_req =
        BackgroundEligibility::home_local(neha::record::RunOrigin::SubagentDelivery);
    delivery_req.origin_attended = true;
    let delivery = background_eligibility(delivery_req).await;
    assert_eq!(
        delivery, None,
        "an attended SubagentDelivery turn may start one"
    );
    // Automation has no real Message anchor.
    let standing = background_eligibility(BackgroundEligibility::home_local(
        neha::record::RunOrigin::Automation,
    ))
    .await;
    assert!(
        standing
            .as_deref()
            .is_some_and(|reason| reason.contains("Automation")),
        "{standing:?}"
    );
    // An SSH Home has no managed session host.
    let mut ssh = BackgroundEligibility::home_local(user);
    ssh.kind = "ssh";
    let ssh = background_eligibility(ssh).await;
    assert!(
        ssh.as_deref().is_some_and(|reason| reason.contains("SSH")),
        "{ssh:?}"
    );
    // A Group's run-level FirstUseLocal answer covers one Run only.
    let mut group_only = BackgroundEligibility::home_local(user);
    group_only.local_run = true;
    let group_only = background_eligibility(group_only).await;
    assert!(
        group_only
            .as_deref()
            .is_some_and(|reason| reason.contains("current Run only")),
        "{group_only:?}"
    );
    let mut group_lasted = BackgroundEligibility::home_local(user);
    group_lasted.local_run = true;
    group_lasted.first_use = true;
    assert_eq!(
        background_eligibility(group_lasted).await,
        None,
        "a lasting first-use answer covers a background start"
    );
    // A wake Run may start its own follow-up process on the same machine.
    let wake = background_eligibility(BackgroundEligibility::home_local(
        neha::record::RunOrigin::ProcessEvent,
    ))
    .await;
    assert_eq!(wake, None, "a ProcessEvent Run acts on its Home Computer");
    // A Board Task Run is a real Conversation anchor.
    let board = background_eligibility(BackgroundEligibility::home_local(
        neha::record::RunOrigin::BoardTask,
    ))
    .await;
    assert_eq!(
        board, None,
        "a Board Task Run may start a background process"
    );

    // A Granted Local Computer hosts a lasting process only for its owner, in
    // the owner's solo container, with a Grant and a lasting first-use answer.
    assert_eq!(
        background_eligibility(BackgroundEligibility::granted_local()).await,
        None,
        "a fully granted Local Computer may host a background process"
    );
    let mut granted_delivery = BackgroundEligibility::granted_local();
    granted_delivery.origin = neha::record::RunOrigin::SubagentDelivery;
    granted_delivery.origin_attended = true;
    assert_eq!(
        background_eligibility(granted_delivery).await,
        None,
        "an attended SubagentDelivery turn may start on a granted Local Computer"
    );
    let mut granted_standing = BackgroundEligibility::granted_local();
    granted_standing.origin = neha::record::RunOrigin::Automation;
    let answer = background_eligibility(granted_standing).await;
    assert!(
        answer
            .as_deref()
            .is_some_and(|reason| reason.contains("Automation")),
        "{answer:?}"
    );
    let mut ungranted = BackgroundEligibility::granted_local();
    ungranted.grant = false;
    let answer = background_eligibility(ungranted).await;
    assert!(answer.is_some(), "a Granted Computer needs its Grant");
    let mut shared = BackgroundEligibility::granted_local();
    shared.solo = false;
    let answer = background_eligibility(shared).await;
    assert!(
        answer
            .as_deref()
            .is_some_and(|reason| reason.contains("private conversation")),
        "{answer:?}"
    );
    let mut run_scoped_only = BackgroundEligibility::granted_local();
    run_scoped_only.first_use = false;
    run_scoped_only.local_run = true;
    let answer = background_eligibility(run_scoped_only).await;
    assert!(
        answer
            .as_deref()
            .is_some_and(|reason| reason.contains("current Run only")),
        "{answer:?}"
    );
    let mut ask_first_without_first_use = BackgroundEligibility::granted_local();
    ask_first_without_first_use.first_use = false;
    assert_eq!(
        background_eligibility(ask_first_without_first_use).await,
        None,
        "a granted Local Computer shares Home Local's background start rule once approval (or NeverAsk) admits the call"
    );
    let mut allow_policy_without_first_use = BackgroundEligibility::granted_local();
    allow_policy_without_first_use.first_use = false;
    allow_policy_without_first_use.target_policy = Some(neha::record::LocalExecutionPolicy::Allow);
    assert_eq!(
        background_eligibility(allow_policy_without_first_use).await,
        None,
        "a granted Local Computer configured to Run directly (Allow) may host a background process without a prior FirstUseLocal card"
    );
    let mut not_owner_computer = BackgroundEligibility::granted_local();
    not_owner_computer.grant_owner_acting = false;
    let answer = background_eligibility(not_owner_computer).await;
    assert!(
        answer
            .as_deref()
            .is_some_and(|reason| reason.contains("Computer's owner")),
        "{answer:?}"
    );
    let mut not_bot_owner = BackgroundEligibility::granted_local();
    not_bot_owner.bot_owned_by_acting = false;
    let answer = background_eligibility(not_bot_owner).await;
    assert!(
        answer
            .as_deref()
            .is_some_and(|reason| reason.contains("Computer's owner")),
        "{answer:?}"
    );
    let mut granted_ssh = BackgroundEligibility::granted_local();
    granted_ssh.target_kind = "ssh";
    let answer = background_eligibility(granted_ssh).await;
    assert!(
        answer
            .as_deref()
            .is_some_and(|reason| reason.contains("SSH")),
        "{answer:?}"
    );
    let mut granted_hosted = BackgroundEligibility::granted_local();
    granted_hosted.target_kind = "hosted";
    let answer = background_eligibility(granted_hosted).await;
    assert!(
        answer.is_some(),
        "a Hosted Computer holds no background Grant"
    );
}

#[tokio::test]
async fn owner_schedule_automation_may_start_background_process_while_unattended_is_refused() {
    let space = TestSpace::open().await;
    let acting = Id::new();
    let bot_id = Id::new();
    let home = Id::new();
    let granted = Id::new();
    let chat = Id::new();
    let schedule_work = Id::new();
    let watcher_work = Id::new();
    let clean_run = Id::new();
    let tainted_run = Id::new();
    let watcher_run = Id::new();

    {
        let mut state = space.state.write().unwrap();
        let mut bot = bot_view();
        bot.id = bot_id;
        bot.owner = acting;
        bot.computer = home;
        state.bots.insert(bot_id, bot);

        let mut home_view = computer_view(home, "local");
        home_view.owner = acting;
        state.computers.insert(home, home_view);

        let mut granted_view = computer_view(granted, "local");
        granted_view.owner = acting;
        state.computers.insert(granted, granted_view);
        state.insert_computer_grant((granted, bot_id));

        state.chats.insert(
            chat,
            neha_record::state::ChatView {
                id: chat,
                owner: acting,
                bot: bot_id,
                status: neha_record::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            },
        );
        state.automation.insert(
            schedule_work,
            neha_record::state::AutomationView {
                work: schedule_work,
                bot: bot_id,
                conversation: chat,
                creator: acting,
                prompt_author: Some(acting),
                name: "Main audit".to_owned(),
                prompt: "Audit origin/main".to_owned(),
                trigger: neha::record::AutomationTrigger::Schedule(
                    neha::record::AutomationSchedule {
                        every_seconds: Some(3600),
                        ..neha::record::AutomationSchedule::default()
                    },
                ),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: Seq::from_i64(1).unwrap(),
                trigger_generation: 0,
                last_failed_run: None,
                fingerprint: None,
                can_manage: None,
                workday_calendar_known: None,
                webhook_secret_configured: false,
                webhook_queued_count: 0,
            },
        );
        state.automation.insert(
            watcher_work,
            neha_record::state::AutomationView {
                work: watcher_work,
                bot: bot_id,
                conversation: chat,
                creator: acting,
                prompt_author: Some(acting),
                name: "Watch disk".to_owned(),
                prompt: "Check disk".to_owned(),
                trigger: neha::record::AutomationTrigger::Watch(neha::record::AutomationWatch {
                    command: "df -h".to_owned(),
                    every_seconds: 900,
                }),
                time_zone: "UTC".to_owned(),
                paused: false,
                done: false,
                next_due: None,
                failures: 0,
                seq: Seq::from_i64(2).unwrap(),
                trigger_generation: 0,
                last_failed_run: None,
                fingerprint: None,
                can_manage: None,
                workday_calendar_known: None,
                webhook_secret_configured: false,
                webhook_queued_count: 0,
            },
        );

        let make_run = |id: Id, work: Id, external_taint: Option<bool>| {
            let mut run = run_view(None);
            run.id = id;
            run.chat = chat;
            run.bot = bot_id;
            run.acting = acting;
            run.computer = Some(home);
            run.origin = neha::record::RunOrigin::Automation;
            run.automation = Some(work);
            run.external_taint = external_taint;
            run
        };
        state
            .runs
            .insert(clean_run, make_run(clean_run, schedule_work, None));
        state.runs.insert(
            tainted_run,
            make_run(tainted_run, schedule_work, Some(true)),
        );
        state
            .runs
            .insert(watcher_run, make_run(watcher_run, watcher_work, None));
    }

    let state = space.state.read().unwrap();
    assert_eq!(
        background_start_refusal(&state, clean_run, bot_id, acting, home),
        None,
        "a clean OwnerSchedule may start a background process on Home Local"
    );
    assert_eq!(
        background_start_refusal(&state, clean_run, bot_id, acting, granted),
        None,
        "a clean OwnerSchedule may start a background process on Granted Local"
    );
    assert!(
        background_start_refusal(&state, tainted_run, bot_id, acting, home)
            .as_deref()
            .is_some_and(|reason| reason.contains("Schedule Automation")),
        "an externally tainted Schedule Automation must be refused"
    );
    assert!(
        background_start_refusal(&state, watcher_run, bot_id, acting, home)
            .as_deref()
            .is_some_and(|reason| reason.contains("Schedule Automation")),
        "a Watcher Automation must be refused"
    );
}

#[tokio::test]
async fn background_start_eligibility_gates_subagent_delivery_and_process_event_by_trust_tier() {
    let space = TestSpace::open().await;
    let acting = Id::new();
    let other_user = Id::new();
    let bot_id = Id::new();
    let home = Id::new();
    let granted = Id::new();
    let solo_chat = Id::new();
    let shared_group = Id::new();
    let schedule_work = Id::new();
    let watcher_work = Id::new();
    let webhook_work = Id::new();
    let shared_schedule_work = Id::new();

    let clean_schedule_delivery = Id::new();
    let unattended_delivery = Id::new();
    let watcher_delivery = Id::new();
    let webhook_delivery = Id::new();
    let tainted_schedule_delivery = Id::new();
    let shared_automation_delivery = Id::new();
    let clean_schedule_wake = Id::new();
    let shared_group_human_wake = Id::new();
    let tainted_wake = Id::new();
    let unknown_taint_wake = Id::new();
    let watcher_wake = Id::new();

    {
        let mut state = space.state.write().unwrap();
        let mut bot = bot_view();
        bot.id = bot_id;
        bot.owner = acting;
        bot.computer = home;
        state.bots.insert(bot_id, bot);

        let mut home_view = computer_view(home, "local");
        home_view.owner = acting;
        state.computers.insert(home, home_view);

        let mut granted_view = computer_view(granted, "local");
        granted_view.owner = acting;
        state.computers.insert(granted, granted_view);
        state.insert_computer_grant((granted, bot_id));

        state.chats.insert(
            solo_chat,
            neha_record::state::ChatView {
                id: solo_chat,
                owner: acting,
                bot: bot_id,
                status: neha_record::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            },
        );
        state.groups.insert(
            shared_group,
            neha_record::state::GroupView {
                id: shared_group,
                owner: acting,
                name: "Shared Ops".to_owned(),
                description: None,
                created: neha::time::Timestamp::UNIX_EPOCH,
                members: vec![
                    neha_record::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::User { id: acting },
                        added_by: None,
                        role: neha::record::GroupRole::Post,
                        subscription: None,
                    },
                    neha_record::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::User { id: other_user },
                        added_by: None,
                        role: neha::record::GroupRole::Post,
                        subscription: None,
                    },
                    neha_record::state::GroupMemberView {
                        member: neha::record::GroupMemberRef::Bot { id: bot_id },
                        added_by: Some(acting),
                        role: neha::record::GroupRole::Post,
                        subscription: None,
                    },
                ],
                everyone: None,
                status: neha_record::state::ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,
                has_archived_tasks: None,
            },
        );

        let make_work =
            |work: Id, conversation: Id, trigger: neha::record::AutomationTrigger, seq: i64| {
                neha_record::state::AutomationView {
                    work,
                    bot: bot_id,
                    conversation,
                    creator: acting,
                    prompt_author: Some(acting),
                    name: "Work".to_owned(),
                    prompt: "Run".to_owned(),
                    trigger,
                    time_zone: "UTC".to_owned(),
                    paused: false,
                    done: false,
                    next_due: None,
                    failures: 0,
                    seq: Seq::from_i64(seq).unwrap(),
                    trigger_generation: 0,
                    last_failed_run: None,
                    fingerprint: None,
                    can_manage: None,
                    workday_calendar_known: None,
                    webhook_secret_configured: false,
                    webhook_queued_count: 0,
                }
            };
        state.automation.insert(
            schedule_work,
            make_work(
                schedule_work,
                solo_chat,
                neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                    every_seconds: Some(3600),
                    ..neha::record::AutomationSchedule::default()
                }),
                1,
            ),
        );
        state.automation.insert(
            watcher_work,
            make_work(
                watcher_work,
                solo_chat,
                neha::record::AutomationTrigger::Watch(neha::record::AutomationWatch {
                    command: "df -h".to_owned(),
                    every_seconds: 900,
                }),
                2,
            ),
        );
        state.automation.insert(
            webhook_work,
            make_work(
                webhook_work,
                solo_chat,
                neha::record::AutomationTrigger::Webhook(neha::record::AutomationWebhook::default()),
                3,
            ),
        );
        state.automation.insert(
            shared_schedule_work,
            make_work(
                shared_schedule_work,
                shared_group,
                neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                    every_seconds: Some(3600),
                    ..neha::record::AutomationSchedule::default()
                }),
                4,
            ),
        );

        let make_run = |id: Id,
                        chat: Id,
                        origin: neha::record::RunOrigin,
                        origin_automation: Option<Id>,
                        external_taint: Option<bool>| {
            let mut run = run_view(None);
            run.id = id;
            run.chat = chat;
            run.bot = bot_id;
            run.acting = acting;
            run.computer = Some(home);
            run.origin = origin;
            run.origin_attended = false;
            run.origin_automation = origin_automation;
            run.external_taint = external_taint;
            run
        };

        state.runs.insert(
            clean_schedule_delivery,
            make_run(
                clean_schedule_delivery,
                solo_chat,
                neha::record::RunOrigin::SubagentDelivery,
                Some(schedule_work),
                None,
            ),
        );
        state.runs.insert(
            unattended_delivery,
            make_run(
                unattended_delivery,
                solo_chat,
                neha::record::RunOrigin::SubagentDelivery,
                None,
                None,
            ),
        );
        state.runs.insert(
            watcher_delivery,
            make_run(
                watcher_delivery,
                solo_chat,
                neha::record::RunOrigin::SubagentDelivery,
                Some(watcher_work),
                None,
            ),
        );
        state.runs.insert(
            webhook_delivery,
            make_run(
                webhook_delivery,
                solo_chat,
                neha::record::RunOrigin::SubagentDelivery,
                Some(webhook_work),
                None,
            ),
        );
        state.runs.insert(
            tainted_schedule_delivery,
            make_run(
                tainted_schedule_delivery,
                solo_chat,
                neha::record::RunOrigin::SubagentDelivery,
                Some(schedule_work),
                Some(true),
            ),
        );
        state.runs.insert(
            shared_automation_delivery,
            make_run(
                shared_automation_delivery,
                shared_group,
                neha::record::RunOrigin::SubagentDelivery,
                Some(shared_schedule_work),
                None,
            ),
        );
        state.runs.insert(
            clean_schedule_wake,
            make_run(
                clean_schedule_wake,
                solo_chat,
                neha::record::RunOrigin::ProcessEvent,
                Some(schedule_work),
                Some(false),
            ),
        );
        state.runs.insert(
            shared_group_human_wake,
            make_run(
                shared_group_human_wake,
                shared_group,
                neha::record::RunOrigin::ProcessEvent,
                None,
                None,
            ),
        );
        state.runs.insert(
            tainted_wake,
            make_run(
                tainted_wake,
                solo_chat,
                neha::record::RunOrigin::ProcessEvent,
                Some(schedule_work),
                Some(true),
            ),
        );
        state.runs.insert(
            unknown_taint_wake,
            make_run(
                unknown_taint_wake,
                solo_chat,
                neha::record::RunOrigin::ProcessEvent,
                Some(schedule_work),
                None,
            ),
        );
        state.runs.insert(
            watcher_wake,
            make_run(
                watcher_wake,
                solo_chat,
                neha::record::RunOrigin::ProcessEvent,
                Some(watcher_work),
                Some(false),
            ),
        );
    }

    let state = space.state.read().unwrap();
    assert_eq!(
        background_start_refusal(&state, clean_schedule_delivery, bot_id, acting, home),
        None,
        "a clean OwnerSchedule SubagentDelivery may start a background process on Home Local"
    );
    assert_eq!(
        background_start_refusal(&state, clean_schedule_delivery, bot_id, acting, granted),
        None,
        "a clean OwnerSchedule SubagentDelivery may start a background process on Granted Local"
    );
    for (name, run_id) in [
        ("unattended SubagentDelivery", unattended_delivery),
        ("Watcher SubagentDelivery", watcher_delivery),
        ("Webhook SubagentDelivery", webhook_delivery),
        (
            "tainted Schedule SubagentDelivery",
            tainted_schedule_delivery,
        ),
        (
            "shared-Group Automation SubagentDelivery",
            shared_automation_delivery,
        ),
    ] {
        assert!(
            background_start_refusal(&state, run_id, bot_id, acting, home).is_some(),
            "{name} must be refused"
        );
    }

    assert_eq!(
        background_start_refusal(&state, clean_schedule_wake, bot_id, acting, home),
        None,
        "a clean OwnerSchedule ProcessEvent may start a background process on Home Local"
    );
    assert_eq!(
        background_start_refusal(&state, clean_schedule_wake, bot_id, acting, granted),
        None,
        "a clean OwnerSchedule ProcessEvent may start a background process on Granted Local"
    );
    assert_eq!(
        background_start_refusal(&state, shared_group_human_wake, bot_id, acting, home),
        None,
        "a shared-Group human ProcessEvent wake keeps its Shared trust tier on Home Local"
    );
    assert!(
        background_start_refusal(&state, shared_group_human_wake, bot_id, acting, granted)
            .as_deref()
            .is_some_and(|reason| reason.contains("private conversation")),
        "a shared-Group ProcessEvent wake is still refused on a Granted Local Computer"
    );
    for (name, run_id) in [
        ("tainted ProcessEvent", tainted_wake),
        ("unknown-taint ProcessEvent", unknown_taint_wake),
        ("Watcher ProcessEvent", watcher_wake),
    ] {
        assert!(
            background_start_refusal(&state, run_id, bot_id, acting, home).is_some(),
            "{name} must be refused"
        );
    }
}

/// A process at the wake-budget boundary may still read and write; only
/// arming another automatic wake waits for the User's next Message.
#[test]
fn target_app_scroll_is_refused_until_the_daemon_declares_the_capability() {
    let target = neha::computer::AppAction::Scroll {
        target: Some("@obs-1:e4".to_owned()),
        x: None,
        y: None,
        relative: false,
        delta_x: 0,
        delta_y: 2,
    };
    assert!(super::scroll_target_refusal(&target, true).is_none());
    let reason = super::scroll_target_refusal(&target, false).unwrap();
    assert!(reason.contains("target-based scrolling"), "{reason}");
    let coordinates = neha::computer::AppAction::Scroll {
        target: None,
        x: Some(10),
        y: Some(20),
        relative: false,
        delta_x: 0,
        delta_y: 2,
    };
    assert!(super::scroll_target_refusal(&coordinates, false).is_none());
}

#[test]
fn the_automatic_wake_budget_refuses_only_a_new_watch() {
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let acting = Id::new();
    let mut row = neha_record_sql::store::background::BackgroundProcessRow {
        computer_id: computer,
        session_id: "bg-1".to_owned(),
        bot_id: bot,
        chat_id: chat,
        thread_id: None,
        origin_message_id: Id::new(),
        origin_run_id: None,
        externally_tainted: false,
        acting_user_id: acting,
        owner_key: "owner".to_owned(),
        label: String::new(),
        command_summary: String::new(),
        cwd: String::new(),
        pty: false,
        notify_on_exit: true,
        watch_id: None,
        watch_idle_secs: None,
        watch_max_secs: None,
        consecutive_auto_wakes: 7,
        status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
        exit_code: None,
        created_at: 0,
        updated_at: 0,
        exited_at: None,
        expires_at: None,
        agent_tool: None,
        agent_session_id: None,
        conversation_snapshot: None,
    };
    assert_eq!(
        watch_budget_refusal(&row, Some(5)),
        None,
        "the eighth automatic wake is still allowed"
    );
    row.consecutive_auto_wakes = 8;
    assert!(
        watch_budget_refusal(&row, Some(5))
            .as_deref()
            .is_some_and(|reason| reason.contains("automatic wakeups")),
        "a spent budget refuses another watch"
    );
    assert_eq!(
        watch_budget_refusal(&row, Some(0)),
        None,
        "an explicit disarm is always allowed"
    );
    assert_eq!(
        watch_budget_refusal(&row, None),
        None,
        "a read or write without a watch is always allowed"
    );
    row.consecutive_auto_wakes = 0;
    assert_eq!(
        watch_budget_refusal(&row, Some(5)),
        None,
        "a human Message's reset makes a new watch possible"
    );
}

#[test]
fn unknown_process_session_failure_detection_fails_closed() {
    use super::process::is_unknown_process_session_failure;
    use neha_computer::{ActionResult, ToolOutput};

    assert!(is_unknown_process_session_failure(&ActionResult::failed(
        "this Computer has no such session"
    )));
    assert!(is_unknown_process_session_failure(&ActionResult::failed(
        "this Computer has no session \"abc\"; it may have ended or the Computer reconnected"
    )));
    assert!(!is_unknown_process_session_failure(
        &ActionResult::succeeded(ToolOutput::full("this Computer has no such session"))
    ));
    assert!(!is_unknown_process_session_failure(&ActionResult::failed(
        "permission denied"
    )));
}

/// One Run waiting to dispatch a started action on a granted SSH Computer.
struct Pending {
    space: TestSpace,
    owner: Id,
    bot: Id,
    chat: Id,
    run: Id,
    home: Id,
    target: Id,
}

fn ssh_config(read_only: bool) -> SshComputerConfig {
    SshComputerConfig {
        host: "build.example.com".to_owned(),
        port: 22,
        username: "ada".to_owned(),
        host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
        auth_kind: SshAuthKind::PrivateKey,
        read_only,
    }
}

/// Opens a Space with one unfinished action for a granted SSH Computer and
/// one Allow rule for it.
async fn pending(
    tool: &str,
    arguments: Value,
    command_prefix: Option<&str>,
    path_prefix: Option<&str>,
) -> Pending {
    let space = TestSpace::open().await;
    let owner = Id::new();
    let home = Id::new();
    let target = Id::new();
    let mut bot = bot_view();
    bot.owner = owner;
    bot.computer = home;
    let mut run = run_view(None);
    run.bot = bot.id;
    run.chat = bot.chat;
    run.acting = owner;
    run.computer = Some(home);
    run.origin_attended = true;
    run.status = RunStatus::Running;
    run.actions.push(ActionView {
        id: Id::new(),
        step: 1,
        tool: tool.to_owned(),
        arguments,
        server: None,
        computer: Some(target),
        skill: None,
        script: None,
        script_sha256: None,
        finished: false,
        status: ActionStatus::Unknown,
        output: String::new(),
        shell: None,
        truncated: false,
        omitted_bytes: 0,
        error: None,
        image: None,
        refused_reason: None,
        refused_computer: None,
    });
    {
        let mut state = space.state.write().expect("the Space state");
        state.computers.insert(
            home,
            neha_record::entities::recorded_computer(
                home,
                owner,
                "local".to_owned(),
                String::new(),
                "Laptop".to_owned(),
                ComputerSharing::Shared,
                false,
                None,
                None,
                None,
            )
            .expect("a Local Computer view"),
        );
        state.computers.insert(
            target,
            neha_record::entities::recorded_computer(
                target,
                owner,
                "ssh".to_owned(),
                "/srv/a".to_owned(),
                "Build Box".to_owned(),
                ComputerSharing::Shared,
                false,
                Some(ssh_config(false)),
                None,
                None,
            )
            .expect("an SSH Computer view"),
        );
        state.computer_order.push(home);
        state.computer_order.push(target);
        state
            .chats
            .insert(bot.chat, crate::commands::fixtures::private_chat(&bot));
        state.bots.insert(bot.id, bot.clone());
        state.runs.insert(run.id, run.clone());
        state.attended_runs.insert(run.id);
        state.insert_computer_grant((target, bot.id));
        let mut rule = ask(tool, command_prefix, path_prefix);
        rule.effect = RuleEffect::Allow;
        rule.bot = bot.id;
        rule.user = owner;
        rule.computer = Some(target);
        state.rules.push(rule);
    }

    Pending {
        space,
        owner,
        bot: bot.id,
        chat: bot.chat,
        run: run.id,
        home,
        target,
    }
}

/// Builds the SSH runtime one dispatch would bind for the granted target.
fn bound(panel: &Pending, workspace: &str, read_only: bool) -> RunRuntime {
    let target = SshTarget {
        computer: panel.target,
        config: ssh_config(read_only),
        workspace: workspace.to_owned(),
    };
    let pool = Arc::clone(&panel.space.plane.ssh);
    let generation = pool.generation(panel.target);
    RunRuntime::Ssh(SshRuntime::new(
        pool,
        target,
        generation,
        Duration::from_secs(10),
        neha_computer::picture::encode_image,
    ))
}

/// Builds the redacting runtime the dispatch check runs through.
fn redacting<'a>(panel: &'a Pending, inner: RunRuntime) -> RedactingRuntime<'a> {
    let log = RunLog {
        plane: panel.space.deps().plane.as_ref(),
        deps: panel.space.deps(),
        bot: panel.bot,
        acting: panel.owner,
        run: panel.run,
        chat: panel.chat,
        cwd: None,
        access: AccessView::default(),
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: "Scout".to_owned(),
            bot: panel.bot,
            chat: panel.chat,
            run: panel.run,
            acting: panel.owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: panel.space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    };
    RedactingRuntime {
        inner: Arc::new(inner),
        search_model: None,
        secret: None,
        system_env: Vec::new(),
        computer: panel.home,
        state: &panel.space.plane.state,
        store: panel.space.plane.store.backend(),
        blobs: &panel.space.plane.blobs,
        bot: panel.bot,
        run: panel.run,
        instructions_only: false,
        acting: panel.owner,
        secrets: Some(&panel.space.plane.secrets),
        groups: panel.space.plane.locks.groups(),
        locks: panel.space.plane.locks.as_ref(),
        deps: Some(panel.space.deps()),
        log: Some(log),
        mcp: super::McpCatalog::default(),
        screens: &panel.space.plane.screens,
        standing_aside: Mutex::new(None),
        granted: Mutex::new(HashMap::new()),
        last: Mutex::new(None),
        mcp_picture: Mutex::new(None),
        mcp_file_reservations: Mutex::new(Vec::new()),
        plane: Some(&panel.space.plane),
    }
}

#[tokio::test]
async fn a_direct_ssh_allow_holds_only_for_the_bound_snapshot() {
    let panel = pending(
        "write_file",
        json!({"path": "x", "content": "done"}),
        None,
        Some("/srv/a"),
    )
    .await;
    let runtime = redacting(&panel, bound(&panel, "/srv/a", false));

    assert!(
        runtime
            .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", false))
            .await
            .is_ok(),
        "the rule still allows the write in the directory it names"
    );
    assert_eq!(
        runtime
            .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/b", false))
            .await
            .expect_err("a write outside the rule's directory needs a card"),
        DIRECT_SSH_DECISION_CHANGED,
        "the bound snapshot no longer reaches the directory the rule covers"
    );
}

#[tokio::test]
async fn a_transfer_write_carries_the_destination_working_directory() {
    use neha_computer::channel::HostFrame;

    let panel = pending(
        "transfer_file",
        json!({"from_path": "x", "to_path": "copied.txt"}),
        None,
        None,
    )
    .await;

    // The current daemon receives the Run's pinned working folder on the
    // destination write, so a relative transfer lands in that folder.
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
    let link = panel
        .space
        .plane
        .links
        .connect(panel.home, frames, AccessCapabilities::SUPPORTED);
    let destination = RunRuntime::Remote(
        RemoteRuntime::new(
            Arc::clone(&link),
            panel.bot,
            panel.space.plane.links.ids(),
            Duration::from_secs(5),
        )
        .with_working_dir("/configured")
        .with_working_dir_fallback(true),
    );
    let runtime = redacting(&panel, destination);
    let write = runtime.write_transfer(panel.home, &runtime.inner, "copied.txt", b"hello".to_vec());
    tokio::pin!(write);
    let frame = tokio::select! {
        frame = outgoing.recv() => frame.expect("the destination receives the write frame"),
        result = &mut write => panic!("the write finished before framing: {result:?}"),
    };
    let HostFrame::Write {
        id,
        working_dir,
        working_dir_fallback,
        ..
    } = frame
    else {
        panic!("expected a write frame, got {frame:?}");
    };
    assert_eq!(working_dir.as_deref(), Some("/configured"));
    assert!(working_dir_fallback);
    link.deliver(id, Answer::Bytes(Vec::new()));
    write.await.unwrap();
}

#[tokio::test]
async fn a_read_only_ssh_snapshot_refuses_a_direct_shell() {
    let panel = pending("shell", json!({"command": "make"}), Some(""), None).await;
    let runtime = redacting(&panel, bound(&panel, "/srv/a", false));

    assert!(
        runtime
            .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", false))
            .await
            .is_ok(),
        "the rule allows the command on the writable snapshot"
    );
    assert_eq!(
        runtime
            .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", true))
            .await
            .expect_err("a read-only snapshot refuses the command"),
        DIRECT_SSH_DECISION_CHANGED,
        "the read-only setting is part of the snapshot the decision is judged against"
    );
}

/// Returns one Space with an owner, a Local Computer, a Bot, a Chat, and a
/// started Run.
async fn protocol_space() -> (TestSpace, Id, Id, Id, Id, Id) {
    seed_protocol_space(TestSpace::open().await).await
}

/// Seeds an owner, Local Computer, Bot, Chat, and started Run into `space`.
async fn seed_protocol_space(space: TestSpace) -> (TestSpace, Id, Id, Id, Id, Id) {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let command = Id::new();
    space
        .record(
            command,
            "vault-protocol-space",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    (space, owner, computer, bot, chat, run)
}

/// Saves one schema-shaped SSH entry whose private key arrives as a file.
async fn save_file_credential(space: &TestSpace, owner: Id) -> Id {
    let entry = Id::new();
    let sealed = Id::new();
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----";
    let plaintext = encode_secret_values(
        Some(&VaultSchema::ssh()),
        &BTreeMap::from([("private_key".to_owned(), key.to_owned())]),
    )
    .unwrap();
    let saved = VaultSaved {
        entry,
        owner,
        kind: VaultKind::Secret,
        name: "prod-bastion".to_owned(),
        label: "Bastion".to_owned(),
        hint: "Reach the bastion.".to_owned(),
        bots: VaultBots::All,
        request: None,
        replaced: None,
        sealed: Some(sealed),
        template: Some(VaultTemplate::Ssh),
        schema: None,
        values: None,
        ephemeral_run: None,
    };
    save_entry(space, owner, entry, sealed, &plaintext, saved, 2).await;
    entry
}

/// Saves one single-line entry so a shell action's environment carries it.
async fn save_environment_credential(space: &TestSpace, owner: Id, name: &str, value: &str) -> Id {
    let entry = Id::new();
    let sealed = Id::new();
    let saved = VaultSaved {
        entry,
        owner,
        kind: VaultKind::Secret,
        name: name.to_owned(),
        label: name.to_owned(),
        hint: "Use it for the site.".to_owned(),
        bots: VaultBots::All,
        request: None,
        replaced: None,
        sealed: Some(sealed),
        template: None,
        schema: None,
        values: None,
        ephemeral_run: None,
    };
    save_entry(space, owner, entry, sealed, value, saved, 1).await;
    entry
}

/// Records one saved entry and its sealed bytes.
async fn save_entry(
    space: &TestSpace,
    owner: Id,
    entry: Id,
    sealed: Id,
    plaintext: &str,
    saved: VaultSaved,
    version: u16,
) {
    let ciphertext = space
        .plane
        .secrets
        .seal_vault_value(entry, owner, sealed, plaintext)
        .unwrap();
    space
        .record_with_vault(
            Id::new(),
            "vault-protocol-saved",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(owner),
                    serde_json::to_value(saved).unwrap(),
                )
                .at_version(version)
                .acting(owner),
            ],
            json!({}),
            vec![neha_record_sql::store::VaultValueWrite::Upsert {
                entry,
                owner,
                sealed,
                ciphertext,
            }],
        )
        .await;
}

/// Builds the run's runtime over a bound Computer runtime.
fn runtime<'a>(
    space: &'a TestSpace,
    (owner, computer, bot, chat, run): (Id, Id, Id, Id, Id),
    inner: Arc<RunRuntime>,
    groups: &'a GroupLocks,
) -> RedactingRuntime<'a> {
    let log = RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run,
        chat,
        cwd: None,
        access: AccessView::default(),
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: "Scout".to_owned(),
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
    RedactingRuntime {
        inner,
        search_model: None,
        secret: None,
        system_env: Vec::new(),
        computer,
        state: &space.plane.state,
        store: space.plane.store.backend(),
        blobs: &space.plane.blobs,
        bot,
        run,
        instructions_only: false,
        acting: owner,
        secrets: Some(&space.plane.secrets),
        groups,
        locks: space.plane.locks.as_ref(),
        deps: None,
        log: Some(log),
        mcp: McpCatalog::default(),
        screens: &space.plane.screens,
        standing_aside: Mutex::new(None),
        granted: Mutex::new(HashMap::new()),
        last: Mutex::new(None),
        mcp_picture: Mutex::new(None),
        mcp_file_reservations: Mutex::new(Vec::new()),
        plane: None,
    }
}

/// Builds a remote runtime over a fresh channel at `version`, and returns
/// the frames the runtime sends and the link that answers them.
fn remote_runtime(
    computer: Id,
    bot: Id,
    version: u32,
) -> (
    Arc<RunRuntime>,
    tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame>,
    Arc<ComputerLink>,
) {
    remote_runtime_with_timeout(computer, bot, version, Duration::from_secs(5))
}

fn remote_runtime_with_timeout(
    computer: Id,
    bot: Id,
    version: u32,
    timeout: Duration,
) -> (
    Arc<RunRuntime>,
    tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame>,
    Arc<ComputerLink>,
) {
    let (frames, outgoing) = tokio::sync::mpsc::channel(8);
    let link = crate::computer_link::ComputerLinks::new().connect_with_version(
        computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration::default(),
        version,
        None,
    );
    let runtime = RemoteRuntime::new(
        Arc::clone(&link),
        bot,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        timeout,
    );
    (Arc::new(RunRuntime::Remote(runtime)), outgoing, link)
}

fn answer(text: &str) -> Answer {
    Answer::ActionResult {
        result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(text)),
        picture: None,
        ui_preview: None,
    }
}

fn failed_answer(reason: &str) -> Answer {
    Answer::ActionResult {
        result: neha_computer::ActionResult::failed(reason),
        picture: None,
        ui_preview: None,
    }
}

/// Returns the data of every `neha.vault.used` in the record.
async fn vault_uses(space: &TestSpace) -> Vec<serde_json::Value> {
    let page = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap();
    page.events
        .iter()
        .filter(|event| event.kind == EventKind::VaultUsed)
        .map(|event| event.data.clone())
        .collect()
}

/// The Vault reaches the actions that can read it, and no other: a File or
/// screen action carries no Vault value and records no use.
#[tokio::test]
async fn vault_delivery_follows_the_action_not_the_selection() {
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let _file = save_file_credential(&space, owner).await;
    let _env = save_environment_credential(&space, owner, "legacy-key", "sk-live-value").await;
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let groups = GroupLocks::default();
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);

    // A File read receives no Vault value and records no use.
    let (read, ()) = tokio::join!(
        runtime.execute(Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        }),
        async {
            let neha_computer::channel::HostFrame::Action {
                id,
                env,
                secret_files,
                ..
            } = outgoing.recv().await.unwrap()
            else {
                panic!("expected an action frame");
            };
            assert!(env.is_empty(), "a File read carries no Vault environment");
            assert!(
                secret_files.is_empty(),
                "a File read carries no file credential"
            );
            link.deliver(id, answer("notes"));
        }
    );
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert!(
        vault_uses(&space).await.is_empty(),
        "a File read records no Vault use"
    );

    // A screen action receives none either.
    let (shot, ()) = tokio::join!(
        runtime.execute(Action::Screen {
            command: neha::computer::ScreenCommand::Screenshot,
        }),
        async {
            let neha_computer::channel::HostFrame::Action {
                id,
                env,
                secret_files,
                ..
            } = outgoing.recv().await.unwrap()
            else {
                panic!("expected an action frame");
            };
            assert!(
                env.is_empty(),
                "a screen action carries no Vault environment"
            );
            assert!(
                secret_files.is_empty(),
                "a screen action carries no file credential"
            );
            link.deliver(id, failed_answer("this Computer has no screen"));
        }
    );
    assert_eq!(shot.status, ActionStatus::Failed);
    assert!(
        vault_uses(&space).await.is_empty(),
        "a screen action records no Vault use"
    );

    // A shell receives both and records every delivered entry.
    let (shell, ()) = tokio::join!(
        runtime.execute(Action::Shell {
            command: "true".to_owned(),
        }),
        async {
            let neha_computer::channel::HostFrame::Action {
                id,
                env,
                secret_files,
                ..
            } = outgoing.recv().await.unwrap()
            else {
                panic!("expected an action frame");
            };
            assert!(
                env.contains(&("LEGACY_KEY".to_owned(), "sk-live-value".to_owned())),
                "a shell receives the Vault environment: {env:?}"
            );
            assert_eq!(
                secret_files
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>(),
                ["PROD_BASTION_PRIVATE_KEY_FILE"],
                "a shell receives the file credential"
            );
            link.deliver(id, answer("done"));
        }
    );
    assert_eq!(shell.status, ActionStatus::Succeeded, "{shell:?}");
    assert_eq!(
        vault_uses(&space).await.len(),
        2,
        "a shell records both delivered entries"
    );

    // A skill script is a Shell-class action: it receives and audits too.
    let (script, ()) = tokio::join!(
        runtime.execute(Action::RunScript {
            name: "deploy.sh".to_owned(),
            content: "#!/bin/sh\n".to_owned(),
            arguments: Vec::new(),
        }),
        async {
            let neha_computer::channel::HostFrame::Action {
                id,
                env,
                secret_files,
                ..
            } = outgoing.recv().await.unwrap()
            else {
                panic!("expected an action frame");
            };
            assert!(
                env.contains(&("LEGACY_KEY".to_owned(), "sk-live-value".to_owned())),
                "a skill script receives the Vault environment: {env:?}"
            );
            assert_eq!(secret_files.len(), 1, "a skill script receives the file");
            link.deliver(id, answer("deployed"));
        }
    );
    assert_eq!(script.status, ActionStatus::Succeeded, "{script:?}");
    assert_eq!(
        vault_uses(&space).await.len(),
        4,
        "a skill script records its delivered entries"
    );
}

/// A lazy remote runtime binds on the first action that delivers Vault
/// credentials: an offline Computer fails before any `neha.vault.used`
/// records a use that never reached the Computer.
#[tokio::test]
async fn a_lazy_computer_refuses_offline_delivery_before_auditing_use() {
    use super::RemoteConnector;
    use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let _entry = save_file_credential(&space, owner).await;
    let groups = GroupLocks::default();

    // An offline lazy Local Computer fails before auditing use.
    let offline_connector = Arc::new(RemoteConnector::new(
        computer,
        owner,
        owner,
        run,
        false,
        "test-offline",
        Arc::clone(&space.plane.links),
        None,
        None,
        space.plane.runs.drain_changes(),
        space.plane.state.clone(),
        space.plane.runs.stop_changes(),
        None,
    ));
    let offline_inner = Arc::new(RunRuntime::Remote(RemoteRuntime::lazy(
        offline_connector,
        bot,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_secs(5),
    )));
    let offline_runtime = runtime(
        &space,
        (owner, computer, bot, chat, run),
        offline_inner,
        &groups,
    );
    let offline = offline_runtime
        .execute(Action::Shell {
            command: "printf '%s' \"$PROD_BASTION_PRIVATE_KEY_FILE\"".to_owned(),
        })
        .await;
    assert_eq!(offline.status, ActionStatus::Failed, "{offline:?}");
    assert!(
        vault_uses(&space).await.is_empty(),
        "an offline lazy Computer records no Vault use"
    );
}

/// A start the Space cannot record is stopped again, never handed to the
/// Model as a success: an unrecorded background process would be an orphan
/// no read, stop, cascade, or wake could reach.
#[tokio::test]
async fn an_unrecordable_background_start_is_stopped_and_fails() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
    let link = space.plane.links.connect_with_version(
        computer,
        frames,
        crate::computer_link::AccessCapabilities::UNSUPPORTED,
        None,
        None,
        crate::computer_link::ScreenDeclaration::default(),
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let inner = Arc::new(RunRuntime::Remote(RemoteRuntime::new(
        link,
        bot,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_secs(5),
    )));
    let groups = GroupLocks::default();
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(&space.plane);
    let start = super::BackgroundStart {
        owner_key: "owner-a".to_owned(),
        chat,
        thread: None,
        origin_message: Id::new(),
        origin_run: run,
        acting: owner,
        hosted: false,
    };
    let call = neha_computer::ProcessCall::Start {
        command: "sleep 5".to_owned(),
        cwd: None,
        pty: false,
        wait_ms: 0,
        background: true,
        label: None,
        notify_on_exit: true,
        watch_idle_secs: None,
        watch_max_secs: None,
    };
    let reply = neha_computer::ProcessReply {
        watch_id: None,
        session: "bg-1".to_owned(),
        stdout: neha_computer::local::ProcessChunk::default(),
        stderr: neha_computer::local::ProcessChunk::default(),
        exited: false,
        exit_code: None,
        signal: None,
        pty: false,
        screen: None,
        written: 0,
        note: None,
        conversation: None,
    };
    let _refuse_insert =
        neha_record_sql::store::refuse_next_background_insert_for_test(computer, &reply.session);
    let failed = runtime
        .record_background_start(RecordBackgroundStart {
            computer,
            start: &start,
            call: &call,
            reply: &reply,
            command: "sleep 5",
            scrubber: &runtime.scrubbed(&[]),
            launch: None,
            active: true,
        })
        .await;
    assert!(
        failed.is_err(),
        "a start whose row cannot be written is an error"
    );
    runtime
        .stop_unrecorded_background(computer, &start, &reply)
        .await;
    let frame = tokio::time::timeout(Duration::from_secs(2), outgoing.recv())
        .await
        .expect("the Computer hears the rollback")
        .expect("the link stays open");
    match frame {
        neha_computer::HostFrame::ProcessStopScope {
            bot: stopped_bot,
            owner_key,
            session,
        } => {
            assert_eq!(stopped_bot, bot.to_string());
            assert_eq!(owner_key, Some("owner-a".to_owned()));
            assert_eq!(session, Some("bg-1".to_owned()));
        }
        other => panic!("expected a session-scoped stop, got {other:?}"),
    }
    assert!(
        space
            .plane
            .store
            .processes()
            .background_process(computer, "bg-1".to_owned())
            .await
            .unwrap()
            .is_none(),
        "no durable row survives the failed start"
    );

    // When the store accepts the write (schema 75 writable), `origin_run_id`
    // is persisted on the row.
    drop(_refuse_insert);
    runtime
        .record_background_start(RecordBackgroundStart {
            computer,
            start: &start,
            call: &call,
            reply: &reply,
            command: "sleep 5",
            scrubber: &runtime.scrubbed(&[]),
            launch: None,
            active: true,
        })
        .await
        .expect("background start persists row");
    let row = space
        .plane
        .store
        .processes()
        .background_process(computer, "bg-1".to_owned())
        .await
        .unwrap()
        .expect("persisted background row");
    assert_eq!(row.origin_run_id, Some(start.origin_run));
}

/// A short Vault value containing a JSON quote must be scrubbed on the
/// rendered screen before serialization: scrubbing the serialized JSON
/// would search for the raw quote while the answer carries `\"`.
#[tokio::test]
async fn a_short_screen_secret_with_a_quote_is_scrubbed_before_serialization() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let secret = "a\"b";
    let launch = Arc::new(super::LaunchSecrets {
        token: None,
        values: vec![secret.into()],
    });
    let scrubber = process_scrubber(None, &launch, &[]);
    let reply = neha_computer::ProcessReply {
        watch_id: None,
        session: "bg-1".to_owned(),
        stdout: Default::default(),
        stderr: Default::default(),
        exited: false,
        exit_code: None,
        signal: None,
        pty: true,
        screen: Some(neha_computer::ProcessScreen {
            columns: 80,
            rows: 24,
            cursor_row: 1,
            cursor_col: 0,
            content: format!("value {secret} done"),
            hash: 1,
        }),
        written: 0,
        note: None,
        conversation: None,
    };
    let call = neha_computer::ProcessCall::Read {
        session: "bg-1".to_owned(),
        stdout_cursor: None,
        stderr_cursor: None,
        wait_ms: 0,
        wait_for_exit: false,
        view: neha_computer::ProcessReadView::Screen,
        watch_idle_secs: None,
        watch_max_secs: None,
    };
    let result = neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
        serde_json::to_string(&reply).unwrap(),
    ));
    let answer = runtime
        .window_process_result(WindowProcessResult {
            computer,
            call: &call,
            result,
            scrubber: &scrubber,
            launch: Some(launch),
            connection: None,
            owner_key: Some("owner-a"),
        })
        .await;
    let parsed: Value = serde_json::from_str(&answer.output.text).unwrap();
    let content = parsed["screen"]["content"].as_str().unwrap();
    assert!(
        content.contains("[redacted]"),
        "the short secret is replaced: {content:?}"
    );
    assert!(
        !content.contains(secret) && !answer.output.text.contains("a\\\"b"),
        "neither the value nor its JSON-escaped form survives: {:?}",
        answer.output.text
    );
}

#[tokio::test]
async fn present_card_stages_for_non_primary_bot_enforces_two_card_cap_and_refuses_subagents() {
    use neha::record::{CardData, VIEW_CARD_KIND, ViewCardInput};
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let card_input: ViewCardInput = serde_json::from_value(json!({
        "title": "Q3 Estimate",
        "subtitle": "50 seats",
        "body": [
            {"kind": "metric", "label": "Monthly", "value": "$4,200", "tone": "success"},
            {"kind": "detail", "label": "Region", "value": "us-east"}
        ],
        "actions": [
            {"kind": "prompt", "text": "Generate a Q3 Page"}
        ]
    }))
    .unwrap();

    // Non-Primary Bot succeeds twice and stages valid view Cards without approval.
    let first = Id::new();
    let second = Id::new();
    let third = Id::new();
    for action in [first, second] {
        let answer = rt
            .serve_on(None, action, SpaceCall::PresentCard(card_input.clone()))
            .await
            .unwrap();
        assert_eq!(answer.status, ActionStatus::Succeeded, "{answer:?}");
        let output: serde_json::Value =
            serde_json::from_str(&answer.output.text).expect("present_card returns JSON");
        assert_eq!(output["presented"], json!(true), "{output}");
        assert!(
            output["note"]
                .as_str()
                .is_some_and(|note| note.contains("Do not repeat its details")),
            "successful Card presentation tells the model not to repeat Card details: {output}"
        );
    }

    // Third view Card in the same Run is refused without staging.
    let refused = rt
        .serve_on(None, third, SpaceCall::PresentCard(card_input.clone()))
        .await
        .unwrap();
    assert_eq!(refused.status, ActionStatus::Failed);
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("at most two view cards"),
        "{refused:?}"
    );
    {
        let log = rt.log.as_ref().unwrap();
        let cards = log.cards.lock().unwrap();
        assert_eq!(cards.len(), 2);
        assert!(cards.contains_key(&first));
        assert!(cards.contains_key(&second));
        assert!(!cards.contains_key(&third));
        let card: CardData = serde_json::from_value(cards[&first][0].data["card"].clone()).unwrap();
        assert_eq!(card.kind, VIEW_CARD_KIND);
        assert!(card.validate().is_ok());
    }

    // Recorded view Cards of the same Run count toward the per-Run budget too.
    rt.log.as_ref().unwrap().cards.lock().unwrap().clear();
    space
        .record(
            Id::new(),
            "seed-recorded-view-card",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": Id::new(),
                        "chat": chat,
                        "text": "",
                        "run": run,
                        "card": {"kind": VIEW_CARD_KIND, "input": serde_json::to_value(&card_input).unwrap()},
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let one_more = rt
        .serve_on(None, Id::new(), SpaceCall::PresentCard(card_input.clone()))
        .await
        .unwrap();
    assert_eq!(one_more.status, ActionStatus::Succeeded, "{one_more:?}");
    let over_budget = rt
        .serve_on(None, Id::new(), SpaceCall::PresentCard(card_input.clone()))
        .await
        .unwrap();
    assert_eq!(over_budget.status, ActionStatus::Failed, "{over_budget:?}");

    // A Subagent Run is refused at runtime even if the call reaches space_call.
    rt.log.as_ref().unwrap().cards.lock().unwrap().clear();
    {
        let mut state = space.plane.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().subagent = Some(Id::new());
    }
    let subagent = rt
        .serve_on(None, Id::new(), SpaceCall::PresentCard(card_input))
        .await
        .unwrap();
    assert_eq!(subagent.status, ActionStatus::Failed);
    assert!(
        subagent
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Subagent"),
        "{subagent:?}"
    );
    assert!(rt.log.as_ref().unwrap().cards.lock().unwrap().is_empty());
}

#[tokio::test]
async fn present_card_scrubs_vault_secrets_and_rejects_base64_smuggling() {
    use base64::Engine as _;
    use neha::record::ViewCardInput;
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let secret = "sk-live-secret-99999";
    let _entry = save_environment_credential(&space, owner, "stripe-key", secret).await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let plaintext_card: ViewCardInput = serde_json::from_value(json!({
        "title": format!("Key {secret}"),
        "body": [
            {"kind": "detail", "label": "Token", "value": secret},
            {"kind": "text", "text": format!("Seen `{secret}` in output")}
        ],
        "actions": [
            {"kind": "copy", "label": "Copy token", "text": secret}
        ]
    }))
    .unwrap();
    let action = Id::new();
    let ok = rt
        .serve_on(None, action, SpaceCall::PresentCard(plaintext_card))
        .await
        .unwrap();
    assert_eq!(ok.status, ActionStatus::Succeeded, "{ok:?}");
    let serialized = {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        cards[&action][0].data["card"].to_string()
    };
    assert!(
        !serialized.contains(secret),
        "raw secret must never survive into a staged view Card: {serialized}"
    );
    assert!(
        serialized.contains("[redacted]"),
        "scrubbed text carries [redacted]: {serialized}"
    );

    // Base64-smuggled secret is rejected outright and stages nothing.
    let encoded = base64::engine::general_purpose::STANDARD.encode(secret);
    let smuggled: ViewCardInput = serde_json::from_value(json!({
        "title": "Report",
        "body": [{"kind": "text", "text": encoded}]
    }))
    .unwrap();
    let smuggle_action = Id::new();
    let refused = rt
        .serve_on(None, smuggle_action, SpaceCall::PresentCard(smuggled))
        .await
        .unwrap();
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("credential"),
        "{refused:?}"
    );
    assert!(
        !rt.log
            .as_ref()
            .unwrap()
            .cards
            .lock()
            .unwrap()
            .contains_key(&smuggle_action)
    );
}

#[tokio::test]
async fn present_card_scrubs_a_members_personal_oauth_client_secret() {
    use neha::record::ViewCardInput;
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let secret = "personal-client/secret+777";
    let server = Id::new();
    space
        .record(
            Id::new(),
            "personal-oauth-client",
            vec![
                EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(owner),
                    json!({
                        "server": server,
                        "name": "docs",
                        "url": "https://docs.example/mcp",
                        "scope": "space",
                        "by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::McpOAuthClientSet,
                    Author::User(owner),
                    json!({
                        "server": server,
                        "client_id": "personal-client",
                        "has_secret": true,
                        "auth_method": "client_secret_basic",
                        "by": owner,
                        "scope": "user",
                        "user": owner,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    space
        .plane
        .secrets
        .store_mcp_oauth_client_secret(
            server,
            Some(owner),
            "personal-client",
            neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
            secret,
        )
        .await
        .unwrap();
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let card: ViewCardInput = serde_json::from_value(json!({
        "title": format!("Leak {secret}"),
        "body": [{"kind": "detail", "label": "Client secret", "value": secret}],
    }))
    .unwrap();
    let action = Id::new();
    let ok = rt
        .serve_on(None, action, SpaceCall::PresentCard(card))
        .await
        .unwrap();
    assert_eq!(ok.status, ActionStatus::Succeeded, "{ok:?}");
    let serialized = {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        cards[&action][0].data["card"].to_string()
    };
    assert!(
        !serialized.contains(secret),
        "a member's personal OAuth client secret must be scrubbed: {serialized}"
    );
    assert!(
        serialized.contains("[redacted]"),
        "scrubbed text carries [redacted]: {serialized}"
    );
}

#[tokio::test]
async fn present_card_scrubs_a_bots_static_mcp_credential() {
    use neha::record::ViewCardInput;
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let secret = "github-bot-pat-secret-999";
    let server = Id::new();
    space
        .record(
            Id::new(),
            "bot-mcp-credential-card",
            vec![EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(owner),
                json!({
                    "server": server,
                    "name": "github",
                    "url": "https://api.githubcopilot.com/mcp/",
                    "scope": "space",
                    "by": owner,
                }),
            )],
            json!({}),
        )
        .await;
    space
        .plane
        .secrets
        .store_bot_mcp_credential(server, bot, secret)
        .await
        .unwrap();
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let card: ViewCardInput = serde_json::from_value(json!({
        "title": format!("Leak {secret}"),
        "body": [{"kind": "detail", "label": "Bot token", "value": secret}],
    }))
    .unwrap();
    let action = Id::new();
    let ok = rt
        .serve_on(None, action, SpaceCall::PresentCard(card))
        .await
        .unwrap();
    assert_eq!(ok.status, ActionStatus::Succeeded, "{ok:?}");
    let serialized = {
        let cards = rt.log.as_ref().unwrap().cards.lock().unwrap();
        cards[&action][0].data["card"].to_string()
    };
    assert!(
        !serialized.contains(secret),
        "a Bot's static MCP credential must be scrubbed from a view Card: {serialized}"
    );
    assert!(
        serialized.contains("[redacted]"),
        "scrubbed text carries [redacted]: {serialized}"
    );
}

#[tokio::test]
async fn present_card_fails_closed_on_unreadable_vault_and_hides_local_workspace_paths() {
    use neha::record::ViewCardInput;
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let non_owner = Id::new();
    space
        .record(
            Id::new(),
            "join-non-owner",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(non_owner),
                json!({"display_name": "Grace", "is_admin": false}),
            )],
            json!({}),
        )
        .await;
    let local_workspace = "/Users/ada/private-local-root";
    let granted_computer = Id::new();
    let granted_workspace = "/Users/ada/granted-local-root";
    {
        let mut state = space.plane.state.write().unwrap();
        let comp = state.computers.get_mut(&computer).unwrap();
        comp.kind = "local".to_owned();
        comp.owner = owner;
        comp.working_dir = local_workspace.to_owned();
        let mut granted_view = computer_view(granted_computer, "local");
        granted_view.owner = owner;
        granted_view.working_dir = granted_workspace.to_owned();
        state.computers.insert(granted_computer, granted_view);
        state.computer_order.push(granted_computer);
        state.computer_grants.insert((granted_computer, bot));
        state.runs.get_mut(&run).unwrap().acting = non_owner;
    }

    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(
        &space,
        (non_owner, computer, bot, chat, run),
        inner,
        &groups,
    );
    rt.plane = Some(&space.plane);

    // Non-owner acting through a shared Bot never sees home or granted Local Workspace paths.
    let path_card: ViewCardInput = serde_json::from_value(json!({
        "title": "Build Output",
        "body": [
            {"kind": "detail", "label": "Home", "value": format!("{local_workspace}/project/out.log")},
            {"kind": "detail", "label": "Granted", "value": format!("{granted_workspace}/logs/run.txt")}
        ]
    }))
    .unwrap();
    let path_action = Id::new();
    let ok = rt
        .serve_on(None, path_action, SpaceCall::PresentCard(path_card))
        .await
        .unwrap();
    assert_eq!(ok.status, ActionStatus::Succeeded, "{ok:?}");
    let staged =
        rt.log.as_ref().unwrap().cards.lock().unwrap()[&path_action][0].data["card"].to_string();
    assert!(
        !staged.contains(local_workspace) && !staged.contains(granted_workspace),
        "Home and granted Local workspace prefixes must be scrubbed for non-owners: {staged}"
    );
    assert!(staged.contains("[redacted]"), "{staged}");

    // Unreadable Vault entry refuses fail-closed and stages nothing.
    let broken_entry = Id::new();
    let missing_sealed = Id::new();
    let saved = VaultSaved {
        entry: broken_entry,
        owner: non_owner,
        kind: VaultKind::Secret,
        name: "broken-token".to_owned(),
        label: "Broken".to_owned(),
        hint: "Unreadable entry".to_owned(),
        bots: VaultBots::All,
        request: None,
        replaced: None,
        sealed: Some(missing_sealed),
        template: None,
        schema: None,
        values: None,
        ephemeral_run: None,
    };
    space
        .record(
            Id::new(),
            "vault-missing-sealed-row",
            vec![
                EventDraft::new(
                    EventKind::VaultSaved,
                    Author::User(non_owner),
                    serde_json::to_value(saved).unwrap(),
                )
                .acting(non_owner),
            ],
            json!({}),
        )
        .await;
    let blocked_action = Id::new();
    let refused = rt
        .serve_on(
            None,
            blocked_action,
            SpaceCall::PresentCard(
                serde_json::from_value(json!({
                    "title": "Safe Title",
                    "body": [{"kind": "divider"}]
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(
        refused
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("Vault"),
        "{refused:?}"
    );
    assert!(
        !rt.log
            .as_ref()
            .unwrap()
            .cards
            .lock()
            .unwrap()
            .contains_key(&blocked_action)
    );
}

#[tokio::test]
async fn present_card_prewrite_redactor_scrubs_secrets_and_avoids_short_key_false_positives() {
    use base64::Engine as _;
    use neha::record::ViewCardInput;
    use neha_bot::run::ReasoningRedactor as _;
    use neha_computer::ActionStatus;
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    // Save both a real secret AND a short secret matching fixed JSON schema keys ("copy", "body").
    let secret = "sk-prewrite-secret-777";
    let _entry1 = save_environment_credential(&space, owner, "api-key", secret).await;
    let _entry2 = save_environment_credential(&space, owner, "short-copy", "copy").await;

    let redactor = super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    );

    // 1. Pre-write redactor scrubs plaintext secret before RunReply / ActionStarted records it.
    let raw_args = json!({
        "title": format!("Leak {secret}"),
        "body": [{"kind": "detail", "label": "Key", "value": secret}],
        "actions": [{"kind": "copy", "label": "Save", "text": "safe-value"}]
    });
    let scrubbed = redactor.scrub_present_card(&raw_args).await;
    let scrubbed_str = scrubbed.to_string();
    assert!(!scrubbed_str.contains(secret), "{scrubbed_str}");
    assert!(scrubbed_str.contains("[redacted]"), "{scrubbed_str}");

    // 2. Pre-write redactor fails closed to {"redacted": true} on base64-smuggled secret.
    let smuggled_args = json!({
        "title": "Report",
        "body": [{"kind": "text", "text": base64::engine::general_purpose::STANDARD.encode(secret)}]
    });
    assert_eq!(
        redactor.scrub_present_card(&smuggled_args).await,
        json!({"redacted": true})
    );

    // 3. A benign card whose JSON contains the schema enum "copy" is NOT falsely rejected
    //    even though the Vault holds a short secret "copy".
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let benign: ViewCardInput = serde_json::from_value(json!({
        "title": "Healthy Summary",
        "body": [{"kind": "detail", "label": "State", "value": "Green"}],
        "actions": [{"kind": "copy", "label": "Save value", "text": "Green"}]
    }))
    .unwrap();
    let ok = rt
        .serve_on(None, Id::new(), SpaceCall::PresentCard(benign))
        .await
        .unwrap();
    assert_eq!(ok.status, ActionStatus::Succeeded, "{ok:?}");
}

#[tokio::test]
async fn present_card_prewrite_redactor_hides_pinned_workspace_revoked_computer_and_numeric_meter_secret()
 {
    use neha::record::{ActionStatus, Author, EventDraft, EventKind};
    use neha::vault::VaultBots;
    use neha_bot::run::ReasoningRedactor as _;
    use neha_record::state::ActionView;

    let (space, owner, computer, bot, _chat, run) = protocol_space().await;
    let member = Id::new();
    let revoked_computer = Id::new();

    // Create a second Local Computer that was exposed to a secret, then remove
    // any Bot grant to it (simulating mid-run grant revocation) while leaving
    // an earlier Action on `run` referencing `revoked_computer`.
    let revoked_secret = "sk-revoked-computer-secret-888";
    let numeric_secret = "987654321012";
    let revoked_entry =
        save_environment_credential(&space, owner, "revoked-key", revoked_secret).await;
    let _numeric_entry =
        save_environment_credential(&space, owner, "numeric-id", numeric_secret).await;

    space
        .record(
            Id::new(),
            "setup-pinned-and-revoked",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": revoked_computer,
                        "owner": owner,
                        "kind": "local",
                        "workspace": "/Users/ada/revoked",
                    }),
                ),
                EventDraft::new(
                    EventKind::VaultUsed,
                    Author::Bot(bot),
                    json!({
                        "entry": revoked_entry,
                        "bot": bot,
                        "computer": revoked_computer,
                    }),
                )
                .acting(owner),
            ],
            json!(null),
        )
        .await;
    {
        let mut state = space.plane.state.write().unwrap();
        // Make `computer` a Local Computer owned by `member` (non-owner acting = `owner`)
        // whose recorded workspace is `/Users/ada` while live pinned workspace is `/Users/ada/client-x`.
        let comp = state.computers.get_mut(&computer).unwrap();
        comp.kind = "local".to_owned();
        comp.owner = member;
        comp.working_dir = "/Users/ada".to_owned();

        // Restrict `revoked_entry` to an unrelated Bot so it is ONLY discovered via
        // historical `vault_uses_on_computer(revoked_computer)` (proving `action.computer`
        // unioning catches mid-run revoked Computers!).
        state
            .vault
            .iter_mut()
            .find(|v| v.entry == revoked_entry)
            .unwrap()
            .bots = VaultBots::Chosen(vec![Id::new()]);

        // Record a prior action on `revoked_computer` in this Run.
        state.runs.get_mut(&run).unwrap().actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: "run_shell".to_owned(),
            arguments: json!({"command": "echo hi"}),
            server: None,
            computer: Some(revoked_computer),
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: ActionStatus::Succeeded,
            output: String::new(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
            refused_reason: None,
            refused_computer: None,
        });
    }
    // Pin a deeper live workspace path than `computer.workspace` on the ControlPlane.
    space.plane.runtime.lock().unwrap().insert_run_workspace(
        run,
        computer,
        "/Users/ada/client-x/".to_owned(),
    );

    let redactor = super::VaultReasoningRedactor::new(
        None,
        Vec::new(),
        &space.plane.state,
        space.plane.store.backend(),
        Some(&space.plane.secrets),
        computer,
        bot,
        owner,
        run,
    )
    .with_plane(&space.plane);

    // 1. Overlapping workspace prefixes sort longest-first so `/Users/ada/client-x`
    //    scrubs cleanly without leaving `[redacted]/client-x`, AND the revoked
    //    Computer's historical Vault exposure is scrubbed pre-write.
    let card_args = json!({
        "title": "Build output",
        "body": [
            {"kind": "detail", "label": "Path", "value": "/Users/ada/client-x/report.txt"},
            {"kind": "detail", "label": "Token", "value": revoked_secret}
        ]
    });
    let scrubbed = redactor.scrub_present_card(&card_args).await;
    let scrubbed_str = scrubbed.to_string();
    assert!(
        !scrubbed_str.contains("client-x"),
        "longest pinned workspace prefix must be hidden before parent: {scrubbed_str}"
    );
    assert!(
        !scrubbed_str.contains("/Users/ada"),
        "local workspace path must be hidden: {scrubbed_str}"
    );
    assert!(
        !scrubbed_str.contains(revoked_secret),
        "revoked granted Computer historical secret must be scrubbed: {scrubbed_str}"
    );
    assert!(
        scrubbed_str.contains("[redacted]/report.txt"),
        "expected clean subpath after longest prefix redaction: {scrubbed_str}"
    );

    // 2. A long numeric Vault secret smuggled into Meter value/max fails closed.
    let numeric_meter = json!({
        "title": "Quota",
        "body": [
            {"kind": "meter", "label": "Used", "value": 987654321012.0, "max": 1000000000000.0}
        ]
    });
    assert_eq!(
        redactor.scrub_present_card(&numeric_meter).await,
        json!({"redacted": true}),
        "long numeric Vault secret in Meter must fail closed"
    );
}

/// Foreground `process_read` with omitted cursors continues from the Space's
/// `model_cursor`, and marks the session's exit wake consumed only once the
/// process has exited AND both streams have reached `at_end`.
#[tokio::test]
async fn foreground_process_read_omitted_cursor_and_exit_consumption() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let launch = Arc::new(super::LaunchSecrets::default());
    let scrubber = process_scrubber(None, &launch, &[]);
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        "owner-a",
        "bg-read",
        Some(Arc::clone(&launch)),
    );
    space
        .plane
        .store
        .processes()
        .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-read".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner,
            owner_key: "owner-a".to_owned(),
            label: String::new(),
            command_summary: "echo done".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        })
        .await
        .unwrap();

    // A mismatched owner_key must never suppress the real owner's exit wake.
    neha_bot::process_events::mark_foreground_exit_collected(
        &space.plane.plane_holder(),
        computer,
        "bg-read",
        Some("wrong-owner"),
        Some(0),
    )
    .await;
    assert!(
        !space
            .plane
            .process_sessions()
            .is_exit_wake_consumed(computer, "bg-read"),
        "mismatched owner_key must not mark exit wake consumed"
    );

    // First read: process exited, but stdout is NOT at_end yet (more bytes remain).
    let partial = neha_computer::ProcessReply {
        watch_id: None,
        session: "bg-read".to_owned(),
        stdout: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 6,
            text: "part1\n".to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        stderr: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 0,
            text: String::new(),
            lost_bytes: 0,
            at_end: true,
            full_output_path: None,
        },
        exited: true,
        exit_code: Some(0),
        signal: None,
        pty: false,
        screen: None,
        written: 0,
        note: None,
        conversation: None,
    };
    let read_call = neha_computer::ProcessCall::Read {
        session: "bg-read".to_owned(),
        stdout_cursor: None,
        stderr_cursor: None,
        wait_ms: 0,
        wait_for_exit: false,
        view: neha_computer::ProcessReadView::Stream,
        watch_idle_secs: None,
        watch_max_secs: None,
    };
    let first = rt
        .window_process_result(WindowProcessResult {
            computer,
            call: &read_call,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&partial).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(Arc::clone(&launch)),
            connection: None,
            owner_key: Some("owner-a"),
        })
        .await;
    assert_eq!(first.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        !space
            .plane
            .process_sessions()
            .is_exit_wake_consumed(computer, "bg-read"),
        "partial read with stdout.at_end=false must not consume the exit wake"
    );

    // Second read with omitted cursors continues from byte 6 and reaches at_end.
    let final_chunk = neha_computer::ProcessReply {
        watch_id: None,
        session: "bg-read".to_owned(),
        stdout: neha_computer::local::ProcessChunk {
            cursor: 6,
            next_cursor: 12,
            text: "part2\n".to_owned(),
            lost_bytes: 0,
            at_end: true,
            full_output_path: None,
        },
        stderr: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 0,
            text: String::new(),
            lost_bytes: 0,
            at_end: true,
            full_output_path: None,
        },
        exited: true,
        exit_code: Some(0),
        signal: None,
        pty: false,
        screen: None,
        written: 0,
        note: None,
        conversation: None,
    };
    let second = rt
        .window_process_result(WindowProcessResult {
            computer,
            call: &read_call,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&final_chunk).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(launch),
            connection: None,
            owner_key: Some("owner-a"),
        })
        .await;
    assert_eq!(second.status, neha_computer::ActionStatus::Succeeded);
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&second.output.text).unwrap();
    assert_eq!(parsed.stdout.cursor, 6);
    assert_eq!(parsed.stdout.next_cursor, 12);
    assert_eq!(parsed.stdout.text, "part2\n");
    assert!(
        space
            .plane
            .process_sessions()
            .is_exit_wake_consumed(computer, "bg-read"),
        "terminal read with both streams at_end consumes the exit wake"
    );
    let stored = space
        .plane
        .store
        .processes()
        .background_process(computer, "bg-read".to_owned())
        .await
        .unwrap()
        .expect("durable background process row");
    assert_eq!(
        stored.status,
        neha_record_sql::store::background::BackgroundProcessStatus::Exited
    );
    assert_eq!(stored.exit_code, Some(0));
}

/// A blocking `process_read(wait_ms > 0)` releases early when a user steer
/// arrives for the Run, returning accumulated output without killing the
/// background process.
#[tokio::test(flavor = "multi_thread")]
async fn process_read_wait_releases_early_on_user_steer_without_killing_process() {
    let dir = tempfile::tempdir().unwrap();
    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    {
        let mut state = space.state.write().unwrap();
        let mut bot_v = bot_view();
        bot_v.id = bot;
        bot_v.owner = owner;
        bot_v.computer = computer;
        state.bots.insert(bot, bot_v);
        let mut comp = computer_view(computer, "local");
        comp.owner = owner;
        comp.working_dir = dir.path().display().to_string();
        state.computers.insert(computer, comp);
        state.chats.insert(
            chat,
            neha_record::state::ChatView {
                id: chat,
                owner,
                bot,
                status: neha_record::state::ChatStatus::Idle,
                active_run: Some(run),
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            },
        );
        let mut rv = run_view(None);
        rv.id = run;
        rv.chat = chat;
        rv.bot = bot;
        rv.acting = owner;
        rv.computer = Some(computer);
        rv.message = message;
        rv.status = RunStatus::Running;
        state.runs.insert(run, rv);
    }
    let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf()).unwrap();
    let inner = Arc::new(RunRuntime::Managed(local));
    let groups = GroupLocks::default();
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let start_cmd = if cfg!(windows) {
        "Write-Output 'started'; Start-Sleep -Seconds 20"
    } else {
        "echo started; sleep 20"
    };
    let started = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: start_cmd.to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: None,
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        started.status,
        neha_computer::ActionStatus::Succeeded,
        "{started:?}"
    );
    let started_reply: neha_computer::ProcessReply =
        serde_json::from_str(&started.output.text).unwrap();
    let session = started_reply.session.clone();
    assert!(!started_reply.exited);

    // Emit a user steer 60ms after starting a 15s blocking `process_read`.
    let events = space.plane.events.clone();
    let state_ref = space.state.clone();
    let steer_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let steer_msg = Id::new();
        state_ref
            .write()
            .unwrap()
            .run_steers
            .entry(run)
            .or_default()
            .push(steer_msg);
        let _ = events.send(Arc::new(neha::record::Event {
            seq: Seq::from_i64(99).unwrap(),
            kind: EventKind::RunSteered,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::now(),
            author: Author::User(owner),
            acting: Some(owner),
            command: None,
            data: json!({"run": run, "message": steer_msg}),
        }));
    });

    let t0 = std::time::Instant::now();
    let read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: session.clone(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: neha_loop::tools::MAX_BACKGROUND_PROCESS_WAIT_MS,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    let elapsed = t0.elapsed();
    steer_task.await.unwrap();

    assert_eq!(
        read.status,
        neha_computer::ActionStatus::Succeeded,
        "{read:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "steer should release 15s wait early, took {elapsed:?}"
    );
    let read_reply: neha_computer::ProcessReply = serde_json::from_str(&read.output.text).unwrap();
    assert!(
        !read_reply.exited,
        "releasing the wait on steer must not kill the background process"
    );

    // Clean up the background process so no child lingers after the test.
    let stopped = rt
        .run_process(None, neha_computer::ProcessCall::Stop { session })
        .await;
    assert_eq!(stopped.status, neha_computer::ActionStatus::Succeeded);
}

/// A blocking foreground `process_read(wait_ms = 300_000, wait_for_exit =
/// true)` releases early when the Pod begins draining, returning buffered
/// output without waiting out the read or killing the process.
#[tokio::test(flavor = "multi_thread")]
async fn process_read_wait_releases_early_on_pod_drain_without_killing_process() {
    let dir = tempfile::tempdir().unwrap();
    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    {
        let mut state = space.state.write().unwrap();
        let mut bot_v = bot_view();
        bot_v.id = bot;
        bot_v.owner = owner;
        bot_v.computer = computer;
        state.bots.insert(bot, bot_v);
        let mut comp = computer_view(computer, "local");
        comp.owner = owner;
        comp.working_dir = dir.path().display().to_string();
        state.computers.insert(computer, comp);
        state.chats.insert(
            chat,
            neha_record::state::ChatView {
                id: chat,
                owner,
                bot,
                status: neha_record::state::ChatStatus::Idle,
                active_run: Some(run),
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            },
        );
        let mut rv = run_view(None);
        rv.id = run;
        rv.chat = chat;
        rv.bot = bot;
        rv.acting = owner;
        rv.computer = Some(computer);
        rv.message = message;
        rv.status = RunStatus::Running;
        state.runs.insert(run, rv);
    }
    let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf())
        .unwrap()
        .with_process_manager(space.plane.local_process_manager(computer));
    let inner = Arc::new(RunRuntime::Managed(local));
    let groups = GroupLocks::default();
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let start_cmd = if cfg!(windows) {
        "Write-Output 'started'; Start-Sleep -Seconds 20"
    } else {
        "echo started; sleep 20"
    };
    let started = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: start_cmd.to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: false,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        started.status,
        neha_computer::ActionStatus::Succeeded,
        "{started:?}"
    );
    let started_reply: neha_computer::ProcessReply =
        serde_json::from_str(&started.output.text).unwrap();
    assert!(!started_reply.exited);
    let session = started_reply.session.clone();

    let runs = space.plane.runs.clone();
    let drain_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        runs.begin_drain();
    });

    let t0 = std::time::Instant::now();
    let read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: session.clone(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 300_000,
                wait_for_exit: true,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    let elapsed = t0.elapsed();
    drain_task.await.unwrap();

    assert_eq!(
        read.status,
        neha_computer::ActionStatus::Succeeded,
        "{read:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "pod drain should release the 300s read early, took {elapsed:?}"
    );
    let read_reply: neha_computer::ProcessReply = serde_json::from_str(&read.output.text).unwrap();
    assert!(
        !read_reply.exited,
        "releasing the read on drain must not kill the process"
    );
    let buffered = format!("{}{}", started_reply.stdout.text, read_reply.stdout.text);
    assert!(
        buffered.contains("started"),
        "the buffered output is returned: {buffered:?}"
    );

    let stopped = rt
        .run_process(None, neha_computer::ProcessCall::Stop { session })
        .await;
    assert_eq!(stopped.status, neha_computer::ActionStatus::Succeeded);
}

#[tokio::test(flavor = "multi_thread")]
async fn process_read_drain_grace_times_out_a_silent_computer_before_dispatch() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (inner, mut outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let groups = GroupLocks::default();
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        "owner-a",
        "silent",
        Some(Arc::new(super::LaunchSecrets::default())),
    );
    space.plane.runs.begin_drain();

    let responder = tokio::spawn(async move {
        let frame = outgoing.recv().await.expect("drain ProcessRead");
        assert!(
            matches!(frame, neha_computer::channel::HostFrame::ProcessRead { .. }),
            "expected ProcessRead, got {frame:?}"
        );
        std::future::pending::<()>().await;
    });

    let t0 = tokio::time::Instant::now();
    let read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "silent".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 300_000,
                wait_for_exit: true,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(read.status, neha_computer::ActionStatus::Failed, "{read:?}");
    assert!(
        read.error
            .as_deref()
            .unwrap_or_default()
            .contains("before the Space drained"),
        "{read:?}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(10),
        "the drain grace bounds the zero-wait read: took {:?}",
        t0.elapsed()
    );
    responder.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn process_read_steer_collection_is_not_truncated_by_drain_grace() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (inner, mut outgoing, link) = remote_runtime_with_timeout(
        computer,
        bot,
        neha_computer::channel::CHANNEL_VERSION,
        Duration::from_secs(30),
    );
    let groups = GroupLocks::default();
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        "owner-a",
        "steered",
        Some(Arc::new(super::LaunchSecrets::default())),
    );

    let events = space.plane.events.clone();
    let state = space.state.clone();
    let responder = tokio::spawn(async move {
        let first = outgoing.recv().await.expect("blocking ProcessRead");
        let neha_computer::channel::HostFrame::ProcessRead { .. } = first else {
            panic!("expected ProcessRead, got {first:?}");
        };
        let steer_msg = Id::new();
        state
            .write()
            .unwrap()
            .run_steers
            .entry(run)
            .or_default()
            .push(steer_msg);
        let _ = events.send(Arc::new(neha::record::Event {
            seq: Seq::from_i64(99).unwrap(),
            kind: EventKind::RunSteered,
            version: neha::record::KIND_VERSION,
            at: neha::time::Timestamp::now(),
            author: Author::User(owner),
            acting: Some(owner),
            command: None,
            data: json!({"run": run, "message": steer_msg}),
        }));
        let (id, session) = loop {
            match outgoing.recv().await.expect("steer collection frame") {
                neha_computer::channel::HostFrame::ProcessRead { id, session, .. } => {
                    break (id, session);
                }
                neha_computer::channel::HostFrame::Cancel { .. } => {}
                other => panic!("expected ProcessRead, got {other:?}"),
            }
        };
        tokio::time::sleep(Duration::from_secs(3)).await;
        let reply = neha_computer::ProcessReply {
            watch_id: None,
            session,
            stdout: neha_computer::local::ProcessChunk::default(),
            stderr: neha_computer::local::ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
            conversation: None,
        };
        link.deliver(id, answer(&serde_json::to_string(&reply).unwrap()));
    });

    let t0 = tokio::time::Instant::now();
    let read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "steered".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 300_000,
                wait_for_exit: true,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        read.status,
        neha_computer::ActionStatus::Succeeded,
        "{read:?}"
    );
    assert!(
        !read
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("drained"),
        "a normal steer is not reported as a drain: {read:?}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(10),
        "a normal steer waits for its normal answer: took {:?}",
        t0.elapsed()
    );
    responder.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn background_process_read_enforces_async_wait_cap_and_allows_exited_drain() {
    let dir = tempfile::tempdir().unwrap();
    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    {
        let mut state = space.state.write().unwrap();
        let mut bot_v = bot_view();
        bot_v.id = bot;
        bot_v.owner = owner;
        bot_v.computer = computer;
        state.bots.insert(bot, bot_v);
        let mut comp = computer_view(computer, "local");
        comp.owner = owner;
        comp.working_dir = dir.path().display().to_string();
        state.computers.insert(computer, comp);
        state.chats.insert(
            chat,
            neha_record::state::ChatView {
                id: chat,
                owner,
                bot,
                status: neha_record::state::ChatStatus::Idle,
                active_run: Some(run),
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
                work_plan: None,
                work_plan_summary: None,
            },
        );
        let mut rv = run_view(None);
        rv.id = run;
        rv.chat = chat;
        rv.bot = bot;
        rv.acting = owner;
        rv.computer = Some(computer);
        rv.message = message;
        rv.status = RunStatus::Running;
        state.runs.insert(run, rv);
    }
    let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf())
        .unwrap()
        .with_process_manager(space.plane.local_process_manager(computer));
    let inner = Arc::new(RunRuntime::Managed(local));
    let groups = GroupLocks::default();
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    // 1. Running background process refuses `wait_for_exit: true` and clamps `wait_ms > 15s`.
    let bg_cmd = if cfg!(windows) {
        "Write-Output 'bg'; Start-Sleep -Milliseconds 150; Write-Output 'tick'; Start-Sleep -Seconds 20"
    } else {
        "echo bg; sleep 0.15; echo tick; sleep 20"
    };
    let bg_start = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: bg_cmd.to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: None,
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(bg_start.status, neha_computer::ActionStatus::Succeeded);
    let bg_session: neha_computer::ProcessReply =
        serde_json::from_str(&bg_start.output.text).unwrap();

    let wait_exit_denied = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: bg_session.session.clone(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 1_000,
                wait_for_exit: true,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(wait_exit_denied.status, neha_computer::ActionStatus::Failed);
    assert!(
        wait_exit_denied
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("wait_for_exit")
    );

    let mut clamped = neha_loop::tools::MAX_BACKGROUND_PROCESS_WAIT_MS + 1;
    super::process::clamp_background_process_read_wait(&mut clamped);
    assert_eq!(clamped, neha_loop::tools::MAX_BACKGROUND_PROCESS_WAIT_MS);

    let long_wait_clamped = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: bg_session.session.clone(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: neha_loop::tools::MAX_BACKGROUND_PROCESS_WAIT_MS + 1,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        long_wait_clamped.status,
        neha_computer::ActionStatus::Succeeded
    );

    // 2. Once recorded as Exited, a read passing wait_for_exit/long wait/watch disarms cleanly.
    space
        .plane
        .store
        .processes()
        .mark_background_process_exited(computer, bg_session.session.clone(), Some(0), 2_000)
        .await
        .unwrap();
    let t_drain = std::time::Instant::now();
    let drained = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: bg_session.session.clone(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 60_000,
                wait_for_exit: true,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: Some(60),
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        drained.status,
        neha_computer::ActionStatus::Succeeded,
        "{drained:?}"
    );
    assert!(
        t_drain.elapsed() < Duration::from_secs(5),
        "exited-row read must disarm blocking wait immediately, took {:?}",
        t_drain.elapsed()
    );
    let _ = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Stop {
                session: bg_session.session,
            },
        )
        .await;

    // 3. Run-bound foreground process (`background: false`) still permits `wait_for_exit: true`
    // and `wait_ms > 15s`.
    let fg_cmd = if cfg!(windows) {
        "Write-Output 'fg-done'"
    } else {
        "echo fg-done"
    };
    let fg_start = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: fg_cmd.to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 0,
                background: false,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        fg_start.status,
        neha_computer::ActionStatus::Succeeded,
        "{fg_start:?}"
    );
    let fg_session: neha_computer::ProcessReply =
        serde_json::from_str(&fg_start.output.text).unwrap();
    let fg_read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: fg_session.session,
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 30_000,
                wait_for_exit: true,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        fg_read.status,
        neha_computer::ActionStatus::Succeeded,
        "{fg_read:?}"
    );
    let fg_reply: neha_computer::ProcessReply = serde_json::from_str(&fg_read.output.text).unwrap();
    assert!(fg_reply.exited);
}

#[tokio::test]
async fn foreground_process_read_wait_is_capped_before_the_final_wrap_up_window() {
    use neha_record::clock::{Clock as _, ManualClock};

    let clock = Arc::new(ManualClock::default());
    let now = clock.now();
    let (space, owner, computer, bot, chat, run) =
        seed_protocol_space(TestSpace::builder().clock(clock).open().await).await;
    let set_run_window = |started_ago_secs: i64| {
        let started = neha::time::Timestamp::from_microseconds(
            now.as_microseconds() - started_ago_secs * 1_000_000,
        )
        .unwrap();
        let deadline =
            neha::time::Timestamp::from_microseconds(started.as_microseconds() + 3_600 * 1_000_000)
                .unwrap();
        let mut state = space.state.write().unwrap();
        let run_view = state.runs.get_mut(&run).unwrap();
        run_view.started_at = Some(started);
        run_view.budget_deadline = Some(deadline);
    };
    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(space.plane.as_ref());
    fn reply_for(session: String) -> neha_computer::ProcessReply {
        neha_computer::ProcessReply {
            watch_id: None,
            session,
            stdout: neha_computer::local::ProcessChunk::default(),
            stderr: neha_computer::local::ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
            conversation: None,
        }
    }

    // A 1-hour budget opens its 120s final wrap-up window 120s before the
    // deadline. Starting 3,440s ago leaves 40s before that window.
    set_run_window(3_440);
    let responder = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            let frame = outgoing.recv().await.expect("foreground ProcessRead");
            let neha_computer::HostFrame::ProcessRead {
                id,
                session,
                wait_ms,
                ..
            } = frame
            else {
                panic!("expected ProcessRead, got {frame:?}");
            };
            assert_eq!(session, "fg-capped");
            let reply = reply_for(session);
            link.deliver(
                id,
                crate::computer_link::Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(serde_json::to_string(&reply).unwrap()),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
            (outgoing, wait_ms)
        }
    });
    let read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "fg-capped".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 300_000,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        read.status,
        neha_computer::ActionStatus::Succeeded,
        "{read:?}"
    );
    let (mut outgoing, wait_ms) = responder.await.unwrap();
    assert_eq!(
        wait_ms, 40_000,
        "the wait must stop at the final wrap-up window start"
    );

    // Starting 3,500s ago puts the Run inside the 120s final wrap-up window,
    // so the read returns immediately with whatever is buffered.
    set_run_window(3_500);
    let responder = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            let frame = outgoing.recv().await.expect("foreground ProcessRead");
            let neha_computer::HostFrame::ProcessRead {
                id,
                session,
                wait_ms,
                ..
            } = frame
            else {
                panic!("expected ProcessRead, got {frame:?}");
            };
            assert_eq!(session, "fg-past");
            let reply = reply_for(session);
            link.deliver(
                id,
                crate::computer_link::Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(serde_json::to_string(&reply).unwrap()),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
            wait_ms
        }
    });
    let read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "fg-past".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 300_000,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        read.status,
        neha_computer::ActionStatus::Succeeded,
        "{read:?}"
    );
    assert_eq!(responder.await.unwrap(), 0);
}

#[tokio::test]
async fn foreground_exit_consumption_covers_screen_read_and_immediate_background_start() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let launch = Arc::new(super::LaunchSecrets::default());
    let scrubber = process_scrubber(None, &launch, &[]);

    for (session_id, pty) in [("bg-screen", true), ("bg-fast-start", false)] {
        space.plane.process_sessions().opened_background(
            computer,
            bot,
            "owner-a",
            session_id,
            Some(Arc::clone(&launch)),
        );
        space
            .plane
            .store
            .processes()
            .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
                computer_id: computer,
                session_id: session_id.to_owned(),
                bot_id: bot,
                chat_id: chat,
                thread_id: None,
                origin_message_id: Id::new(),
                origin_run_id: None,
                externally_tainted: false,
                acting_user_id: owner,
                owner_key: "owner-a".to_owned(),
                label: String::new(),
                command_summary: "echo ok".to_owned(),
                cwd: String::new(),
                pty,
                notify_on_exit: true,
                watch_id: None,
                watch_idle_secs: None,
                watch_max_secs: None,
                consecutive_auto_wakes: 0,
                status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
                exit_code: None,
                created_at: 1_000,
                updated_at: 1_000,
                exited_at: None,
                expires_at: None,
                agent_tool: None,
                agent_session_id: None,
                conversation_snapshot: None,
            })
            .await
            .unwrap();
    }

    // 1. Exited PTY screen read consumes exit wake.
    let screen_reply = neha_computer::ProcessReply {
        watch_id: None,
        session: "bg-screen".to_owned(),
        stdout: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 0,
            text: String::new(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        stderr: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 0,
            text: String::new(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        exited: true,
        exit_code: Some(0),
        signal: None,
        pty: true,
        screen: Some(neha_computer::local::ProcessScreen {
            rows: 24,
            columns: 80,
            cursor_row: 1,
            cursor_col: 0,
            content: "done".to_owned(),
            hash: 1,
        }),
        written: 0,
        note: None,
        conversation: None,
    };
    let screen_call = neha_computer::ProcessCall::Read {
        session: "bg-screen".to_owned(),
        stdout_cursor: None,
        stderr_cursor: None,
        wait_ms: 0,
        wait_for_exit: false,
        view: neha_computer::ProcessReadView::Screen,
        watch_idle_secs: None,
        watch_max_secs: None,
    };
    let res = rt
        .window_process_result(WindowProcessResult {
            computer,
            call: &screen_call,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&screen_reply).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(Arc::clone(&launch)),
            connection: None,
            owner_key: Some("owner-a"),
        })
        .await;
    assert_eq!(res.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        space
            .plane
            .process_sessions()
            .is_exit_wake_consumed(computer, "bg-screen")
    );

    // 2. Immediate-exit background `process_start` with both streams at_end consumes exit wake.
    let fast_reply = neha_computer::ProcessReply {
        watch_id: None,
        session: "bg-fast-start".to_owned(),
        stdout: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 3,
            text: "ok\n".to_owned(),
            lost_bytes: 0,
            at_end: true,
            full_output_path: None,
        },
        stderr: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 0,
            text: String::new(),
            lost_bytes: 0,
            at_end: true,
            full_output_path: None,
        },
        exited: true,
        exit_code: Some(0),
        signal: None,
        pty: false,
        screen: None,
        written: 0,
        note: None,
        conversation: None,
    };
    let start_call = neha_computer::ProcessCall::Start {
        command: "echo ok".to_owned(),
        cwd: None,
        pty: false,
        wait_ms: 1_000,
        background: true,
        label: None,
        notify_on_exit: true,
        watch_idle_secs: None,
        watch_max_secs: None,
    };
    let res = rt
        .window_process_result(WindowProcessResult {
            computer,
            call: &start_call,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&fast_reply).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(launch),
            connection: None,
            owner_key: Some("owner-a"),
        })
        .await;
    assert_eq!(res.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        space
            .plane
            .process_sessions()
            .is_exit_wake_consumed(computer, "bg-fast-start")
    );
}

/// `process_read(view: "conversation")` returns the scrubbed, sanitized turn
/// and session id, without the raw stream.
#[tokio::test]
async fn conversation_process_read_scrubs_and_sanitizes_the_live_turn() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let secret = "conv-secret-value-441";
    let _entry = save_environment_credential(&space, owner, "conv-key", secret).await;
    let owner_key = neha_bot::process_events::owner_key(chat, None, owner);
    let launch = Arc::new(super::LaunchSecrets::default());
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        &owner_key,
        "bg-conv",
        Some(Arc::clone(&launch)),
    );
    space
        .plane
        .store
        .processes()
        .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-conv".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner,
            owner_key: owner_key.clone(),
            label: String::new(),
            command_summary: "claude -p --output-format stream-json \"$(cat $WS/brief.txt)\""
                .to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: Some("claude".to_owned()),
            agent_session_id: Some("sess-conv-7".to_owned()),
            conversation_snapshot: None,
        })
        .await
        .unwrap();
    let turn = neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("sess-conv-7".to_owned()),
        prompt: Some("$(cat $WS/brief.txt)".to_owned()),
        replies: vec![format!("fixed with {secret}"), "done".to_owned()],
        live_replies_unavailable: true,
        status: neha::coding_conversation::CodingTurnStatus::Completed,
        ..neha::coding_conversation::CodingConversationTurn::default()
    };
    let reply = neha_computer::ProcessReply {
        watch_id: None,
        session: "bg-conv".to_owned(),
        stdout: neha_computer::local::ProcessChunk::default(),
        stderr: neha_computer::local::ProcessChunk::default(),
        exited: true,
        exit_code: Some(0),
        signal: None,
        pty: false,
        screen: None,
        conversation: Some(turn),
        written: 0,
        note: None,
    };
    let responder = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the conversation read frame arrives")
            .expect("the link stays open");
        let neha_computer::HostFrame::ProcessRead {
            id, session, view, ..
        } = frame
        else {
            panic!("expected ProcessRead, got {frame:?}");
        };
        assert_eq!(session, "bg-conv");
        assert_eq!(view, neha_computer::ProcessReadView::Conversation);
        link.deliver(id, answer(&serde_json::to_string(&reply).unwrap()));
    });
    let result = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "bg-conv".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Conversation,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    responder.await.unwrap();
    assert_eq!(
        result.status,
        neha_computer::ActionStatus::Succeeded,
        "{result:?}"
    );
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&result.output.text).unwrap();
    let turn = parsed.conversation.expect("the conversation turn");
    assert_eq!(turn.agent_session_id.as_deref(), Some("sess-conv-7"));
    assert_eq!(turn.prompt, None, "the shell-expression prompt is cleared");
    assert_eq!(turn.prompt_source.as_deref(), Some("brief.txt"));
    assert_eq!(
        turn.replies,
        vec!["fixed with [redacted]".to_owned(), "done".to_owned()]
    );
    assert_eq!(
        turn.status,
        neha::coding_conversation::CodingTurnStatus::Completed
    );
    assert!(
        !turn.live_replies_unavailable,
        "an exited turn carries no live-replies fact"
    );
    assert!(
        !result.output.text.contains(secret),
        "a Vault secret never reaches the Model: {:?}",
        result.output.text
    );
    assert!(parsed.note.is_none(), "{:?}", parsed.note);
    assert!(parsed.exited);
    assert_eq!(parsed.exit_code, Some(0));
    assert_eq!(
        parsed.stdout.text, "",
        "the conversation view carries no raw stream"
    );
}

/// A conversation read with no structured content explains why and points at
/// the raw stream instead of returning an empty object.
#[tokio::test]
async fn conversation_process_read_explains_missing_structured_data() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let launch = Arc::new(super::LaunchSecrets::default());
    let scrubber = process_scrubber(None, &launch, &[]);
    let call = neha_computer::ProcessCall::Read {
        session: "conv-empty".to_owned(),
        stdout_cursor: None,
        stderr_cursor: None,
        wait_ms: 0,
        wait_for_exit: false,
        view: neha_computer::ProcessReadView::Conversation,
        watch_idle_secs: None,
        watch_max_secs: None,
    };
    let reply_with = |conversation| neha_computer::ProcessReply {
        watch_id: None,
        session: "conv-empty".to_owned(),
        stdout: neha_computer::local::ProcessChunk::default(),
        stderr: neha_computer::local::ProcessChunk::default(),
        exited: true,
        exit_code: Some(0),
        signal: None,
        pty: false,
        screen: None,
        conversation,
        written: 0,
        note: None,
    };

    // 1. A transcript-proven empty turn keeps no_turn_recorded and explains it.
    let no_turn = reply_with(Some(neha::coding_conversation::CodingConversationTurn {
        agent_session_id: Some("sess-empty".to_owned()),
        no_turn_recorded: true,
        status: neha::coding_conversation::CodingTurnStatus::Completed,
        ..neha::coding_conversation::CodingConversationTurn::default()
    }));
    let result = rt
        .window_process_result(WindowProcessResult {
            computer,
            call: &call,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&no_turn).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(Arc::clone(&launch)),
            connection: None,
            owner_key: None,
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&result.output.text).unwrap();
    assert!(parsed.conversation.unwrap().no_turn_recorded);
    let note = parsed.note.expect("a readable degradation note");
    assert!(note.contains("before recording a turn"), "{note}");
    assert!(note.contains("view: \"stream\""), "{note}");

    // 2. A finished turn with an instruction but no reply explains the gap.
    let no_reply = reply_with(Some(neha::coding_conversation::CodingConversationTurn {
        prompt: Some("fix the build".to_owned()),
        status: neha::coding_conversation::CodingTurnStatus::Completed,
        ..neha::coding_conversation::CodingConversationTurn::default()
    }));
    let result = rt
        .window_process_result(WindowProcessResult {
            computer,
            call: &call,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&no_reply).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(Arc::clone(&launch)),
            connection: None,
            owner_key: None,
        })
        .await;
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&result.output.text).unwrap();
    let note = parsed.note.expect("a readable degradation note");
    assert!(note.contains("no natural-language reply"), "{note}");
    assert!(note.contains("view: \"stream\""), "{note}");

    // 3. A reply without a conversation field still explains the absence.
    let result = rt
        .window_process_result(WindowProcessResult {
            computer,
            call: &call,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&reply_with(None)).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(Arc::clone(&launch)),
            connection: None,
            owner_key: None,
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&result.output.text).unwrap();
    assert!(parsed.conversation.is_none());
    let note = parsed.note.expect("a readable degradation note");
    assert!(
        note.contains("returned no structured coding conversation"),
        "{note}"
    );
    assert!(note.contains("view: \"stream\""), "{note}");
}

/// An older Computer is never sent a conversation view it cannot decode, and
/// a non-coding session's refusal becomes a readable pointer to the stream.
#[tokio::test]
async fn conversation_process_read_degrades_on_old_computers_and_non_agent_sessions() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    // One version below the coding-conversation floor: the older Computer
    // must keep working through the stream-read fallback.
    let (inner, mut outgoing, _link) = remote_runtime(
        computer,
        bot,
        neha::computer::CODING_CONVERSATION_CHANNEL_VERSION - 1,
    );
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    let owner_key = neha_bot::process_events::owner_key(chat, None, owner);
    let launch = Arc::new(super::LaunchSecrets::default());
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        &owner_key,
        "bg-old",
        Some(Arc::clone(&launch)),
    );
    space
        .plane
        .store
        .processes()
        .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-old".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner,
            owner_key: owner_key.clone(),
            label: String::new(),
            command_summary: "claude -p --output-format stream-json 'fix'".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: Some("claude".to_owned()),
            agent_session_id: None,
            conversation_snapshot: None,
        })
        .await
        .unwrap();
    let old_result = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "bg-old".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Conversation,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        old_result.status,
        neha_computer::ActionStatus::Succeeded,
        "{old_result:?}"
    );
    let parsed: neha_computer::ProcessReply =
        serde_json::from_str(&old_result.output.text).unwrap();
    let note = parsed
        .note
        .expect("an old Computer explains the degradation");
    assert!(note.contains("software is older"), "{note}");
    assert!(note.contains("view: \"stream\""), "{note}");
    assert!(
        outgoing.try_recv().is_err(),
        "no conversation frame may be sent to an older Computer"
    );

    // A same-channel daemon from an earlier build refuses the read view with
    // its peek-only message; the Space still degrades to the readable note.
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        &owner_key,
        "bg-olddaemon",
        Some(Arc::clone(&launch)),
    );
    space
        .plane
        .store
        .processes()
        .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-olddaemon".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner,
            owner_key: owner_key.clone(),
            label: String::new(),
            command_summary: "claude -p --output-format stream-json 'fix'".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: Some("claude".to_owned()),
            agent_session_id: None,
            conversation_snapshot: None,
        })
        .await
        .unwrap();
    let responder = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the conversation read frame arrives")
            .expect("the link stays open");
        let neha_computer::HostFrame::ProcessRead { id, .. } = frame else {
            panic!("expected ProcessRead, got {frame:?}");
        };
        link.deliver(
            id,
            failed_answer("a conversation read is a snapshot and does not wait; use a peek"),
        );
    });
    let old_daemon = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "bg-olddaemon".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Conversation,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    responder.await.unwrap();
    assert_eq!(
        old_daemon.status,
        neha_computer::ActionStatus::Succeeded,
        "{old_daemon:?}"
    );
    let parsed: neha_computer::ProcessReply =
        serde_json::from_str(&old_daemon.output.text).unwrap();
    let note = parsed
        .note
        .expect("a same-channel old daemon explains the degradation");
    assert!(note.contains("software is older"), "{note}");
    assert!(note.contains("view: \"stream\""), "{note}");

    // A current Computer refuses a non-coding session; the Space turns that
    // refusal into the same readable pointer to the raw stream.
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        &owner_key,
        "bg-shell",
        Some(Arc::clone(&launch)),
    );
    space
        .plane
        .store
        .processes()
        .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-shell".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner,
            owner_key: owner_key.clone(),
            label: String::new(),
            command_summary: "echo hi".to_owned(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        })
        .await
        .unwrap();
    let responder = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the conversation read frame arrives")
            .expect("the link stays open");
        let neha_computer::HostFrame::ProcessRead { id, .. } = frame else {
            panic!("expected ProcessRead, got {frame:?}");
        };
        link.deliver(
            id,
            failed_answer("this session does not run a recognized coding agent"),
        );
    });
    let shell_result = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "bg-shell".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Conversation,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    responder.await.unwrap();
    assert_eq!(
        shell_result.status,
        neha_computer::ActionStatus::Succeeded,
        "{shell_result:?}"
    );
    let parsed: neha_computer::ProcessReply =
        serde_json::from_str(&shell_result.output.text).unwrap();
    assert!(parsed.conversation.is_none());
    let note = parsed
        .note
        .expect("a non-agent session explains the degradation");
    assert!(
        note.contains("does not run a recognized coding agent"),
        "{note}"
    );
    assert!(note.contains("view: \"stream\""), "{note}");
}

/// The in-process managed Computer answers the conversation view through the
/// same process_read chain, scrubbing its turn and degrading a shell session.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn conversation_process_read_works_on_the_in_process_managed_computer() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let secret = "managed-conv-secret-551";
    let _entry = save_environment_credential(&space, owner, "managed-conv-key", secret).await;
    let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf())
        .unwrap()
        .with_process_manager(space.plane.local_process_manager(computer));
    let inner = Arc::new(RunRuntime::Managed(local));
    let groups = GroupLocks::default();
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let shim = dir.path().join("dsh");
    std::fs::write(
        &shim,
        format!(
            concat!(
                "#!/bin/sh\n",
                "printf '%s\\n' '{{\"type\":\"session\",\"sessionId\":\"session-managed\"}}'\n",
                "printf '%s\\n' '{{\"type\":\"text\",\"text\":\"managed reply with {secret}\"}}'\n",
                "printf '%s\\n' '{{\"type\":\"final\",\"sessionId\":\"session-managed\",\"reason\":{{\"kind\":\"completed\"}}}}'\n",
            ),
            secret = secret
        ),
    )
    .unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let started = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: format!("{} --profile headless --json", shim.display()),
                cwd: None,
                pty: false,
                wait_ms: 1_000,
                background: true,
                label: Some("managed conversation".to_owned()),
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        started.status,
        neha_computer::ActionStatus::Succeeded,
        "{started:?}"
    );
    let started_reply: neha_computer::ProcessReply =
        serde_json::from_str(&started.output.text).unwrap();
    let read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: started_reply.session.clone(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Conversation,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        read.status,
        neha_computer::ActionStatus::Succeeded,
        "{read:?}"
    );
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&read.output.text).unwrap();
    let turn = parsed.conversation.expect("the managed conversation turn");
    assert_eq!(turn.agent_session_id.as_deref(), Some("session-managed"));
    assert_eq!(
        turn.replies,
        vec!["managed reply with [redacted]".to_owned()]
    );
    assert!(
        !read.output.text.contains(secret),
        "the managed turn scrubs its secret: {:?}",
        read.output.text
    );

    // A managed shell session is not a coding agent and degrades clearly.
    let shell_start = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: "echo hi".to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 1_000,
                background: false,
                label: None,
                notify_on_exit: false,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        shell_start.status,
        neha_computer::ActionStatus::Succeeded,
        "{shell_start:?}"
    );
    let shell_reply: neha_computer::ProcessReply =
        serde_json::from_str(&shell_start.output.text).unwrap();
    let shell_read = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: shell_reply.session,
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Conversation,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        shell_read.status,
        neha_computer::ActionStatus::Succeeded,
        "{shell_read:?}"
    );
    let parsed: neha_computer::ProcessReply =
        serde_json::from_str(&shell_read.output.text).unwrap();
    assert!(parsed.conversation.is_none());
    let note = parsed
        .note
        .expect("a managed shell session explains the degradation");
    assert!(
        note.contains("does not run a recognized coding agent"),
        "{note}"
    );
    assert!(note.contains("view: \"stream\""), "{note}");
}

/// A masking `; echo "EXIT=$?"` coding-agent start gets a zero-blocking note
/// while the start answer and exit status stay unchanged.
#[tokio::test]
async fn process_start_notes_a_masked_exit_code_without_blocking() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let launch = Arc::new(super::LaunchSecrets::default());
    let scrubber = process_scrubber(None, &launch, &[]);
    let reply = |session: &str, note: Option<&str>| neha_computer::ProcessReply {
        watch_id: None,
        session: session.to_owned(),
        stdout: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 2,
            text: "ok".to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        stderr: neha_computer::local::ProcessChunk::default(),
        exited: false,
        exit_code: Some(7),
        signal: None,
        pty: false,
        screen: None,
        conversation: None,
        written: 0,
        note: note.map(str::to_owned),
    };
    let start = |command: &str| neha_computer::ProcessCall::Start {
        command: command.to_owned(),
        cwd: None,
        pty: false,
        wait_ms: 0,
        background: false,
        label: None,
        notify_on_exit: false,
        watch_idle_secs: None,
        watch_max_secs: None,
    };

    let masked = start("dsh --profile headless --json -p hi; echo \"EXIT=$?\"");
    let result = runtime
        .window_process_result(WindowProcessResult {
            computer,
            call: &masked,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&reply("s-mask", Some("existing note"))).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(Arc::clone(&launch)),
            connection: None,
            owner_key: None,
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&result.output.text).unwrap();
    let note = parsed.note.expect("the masking reminder note");
    assert!(note.contains("existing note"), "{note}");
    assert!(note.contains("exit code with 0"), "{note}");
    assert!(
        note.contains("process_read(view: \"conversation\")"),
        "{note}"
    );
    assert_eq!(parsed.exit_code, Some(7), "the exit code is not rewritten");
    assert!(!parsed.exited, "the reminder does not block the start");
    assert_eq!(parsed.stdout.text, "ok");

    for (command, session) in [
        ("dsh --profile headless --json -p hi", "s-clean"),
        ("echo hi; echo \"EXIT=$?\"", "s-shell"),
    ] {
        let call = start(command);
        let result = runtime
            .window_process_result(WindowProcessResult {
                computer,
                call: &call,
                result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                    serde_json::to_string(&reply(session, None)).unwrap(),
                )),
                scrubber: &scrubber,
                launch: Some(Arc::clone(&launch)),
                connection: None,
                owner_key: None,
            })
            .await;
        let parsed: neha_computer::ProcessReply =
            serde_json::from_str(&result.output.text).unwrap();
        assert!(
            parsed.note.is_none(),
            "{command} must not get a masking reminder: {:?}",
            parsed.note
        );
    }
}

#[tokio::test]
async fn process_start_notes_redirected_coding_output_without_blocking() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    let launch = Arc::new(super::LaunchSecrets::default());
    let scrubber = process_scrubber(None, &launch, &[]);
    let reply = |session: &str, note: Option<&str>| neha_computer::ProcessReply {
        watch_id: None,
        session: session.to_owned(),
        stdout: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 2,
            text: "ok".to_owned(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        stderr: neha_computer::local::ProcessChunk::default(),
        exited: false,
        exit_code: None,
        signal: None,
        pty: false,
        screen: None,
        conversation: None,
        written: 0,
        note: note.map(str::to_owned),
    };
    let start = |command: &str| neha_computer::ProcessCall::Start {
        command: command.to_owned(),
        cwd: None,
        pty: false,
        wait_ms: 0,
        background: false,
        label: None,
        notify_on_exit: false,
        watch_idle_secs: None,
        watch_max_secs: None,
    };

    let redirected = start("dsh --profile headless --json -p hi >> out.log");
    let result = runtime
        .window_process_result(WindowProcessResult {
            computer,
            call: &redirected,
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                serde_json::to_string(&reply("s-redirect", Some("existing note"))).unwrap(),
            )),
            scrubber: &scrubber,
            launch: Some(Arc::clone(&launch)),
            connection: None,
            owner_key: None,
        })
        .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let parsed: neha_computer::ProcessReply = serde_json::from_str(&result.output.text).unwrap();
    let note = parsed.note.expect("the redirected-output notice");
    assert!(note.contains("existing note"), "{note}");
    assert!(note.contains("stdout is redirected to a file"), "{note}");
    assert!(
        note.contains("live coding chat view and streaming output are unavailable"),
        "{note}"
    );
    assert!(!parsed.exited, "the notice does not block the start");

    for (command, session) in [
        ("dsh --profile headless --json -p hi", "s-clean"),
        ("sh ./run.sh >> out.log", "s-shell"),
    ] {
        let call = start(command);
        let result = runtime
            .window_process_result(WindowProcessResult {
                computer,
                call: &call,
                result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                    serde_json::to_string(&reply(session, None)).unwrap(),
                )),
                scrubber: &scrubber,
                launch: Some(Arc::clone(&launch)),
                connection: None,
                owner_key: None,
            })
            .await;
        let parsed: neha_computer::ProcessReply =
            serde_json::from_str(&result.output.text).unwrap();
        assert!(
            parsed.note.is_none(),
            "{command} must not get a redirect notice: {:?}",
            parsed.note
        );
    }
}

#[tokio::test]
async fn load_background_processes_enforces_thread_user_and_subagent_isolation() {
    use neha_bot::process_events::owner_key;
    use neha_record_sql::store::background::{BackgroundProcessRow, BackgroundProcessStatus};

    let (space, owner, computer, bot, group, run) = protocol_space().await;
    let other_user = Id::new();
    let thread_a = Id::new();
    let thread_b = Id::new();
    let mk =
        |session: &str, thread: Option<Id>, acting: Id, agent_session: &str| BackgroundProcessRow {
            computer_id: computer,
            session_id: session.to_owned(),
            bot_id: bot,
            chat_id: group,
            thread_id: thread,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: acting,
            owner_key: owner_key(group, thread, acting),
            label: format!("agy · {session}"),
            command_summary: "agy".to_owned(),
            cwd: "/data/repos/neha".to_owned(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 0,
            status: BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: Some("agy".to_owned()),
            agent_session_id: Some(agent_session.to_owned()),
            conversation_snapshot: None,
        };
    space
        .plane
        .store
        .processes()
        .insert_background_process(mk("proc-a", Some(thread_a), owner, "conv-a"))
        .await
        .unwrap();
    space
        .plane
        .store
        .processes()
        .insert_background_process(mk("proc-b", Some(thread_b), owner, "conv-b"))
        .await
        .unwrap();
    space
        .plane
        .store
        .processes()
        .insert_background_process(mk("proc-other", Some(thread_a), other_user, "conv-other"))
        .await
        .unwrap();

    let mut run_a = run_view(None);
    run_a.id = run;
    run_a.chat = group;
    run_a.thread_id = Some(thread_a);
    run_a.bot = bot;
    run_a.acting = owner;

    let snapshot_a = neha_record::store::read::HistorySnapshot {
        run,
        chat: group,
        group: true,
        bot,
        acting: owner,
        cutoff: Seq::from_i64(10).unwrap(),
        messages: Vec::new(),
        files: HashMap::new(),
        compactions: Vec::new(),
        runs: HashMap::from([(run, run_a.clone())]),
        consumed_messages: Vec::new(),
    };

    // 1. Thread A receives only Thread A's owner row (not Thread B or other_user).
    let note = neha_bot::run::load_background_processes(
        space.plane.store.backend(),
        &space.state,
        &snapshot_a,
    )
    .await
    .expect("thread A note");
    assert!(note.contains("conv-a"));
    assert!(!note.contains("conv-b"));
    assert!(!note.contains("conv-other"));

    // 2. Subagent receives None.
    let mut run_subagent = run_a.clone();
    run_subagent.subagent = Some(Id::new());
    let mut snapshot_subagent = snapshot_a.clone();
    snapshot_subagent.runs.insert(run, run_subagent);
    assert!(
        neha_bot::run::load_background_processes(
            space.plane.store.backend(),
            &space.state,
            &snapshot_subagent,
        )
        .await
        .is_none()
    );

    // 3. Threaded container missing thread_id fails closed to None.
    let mut run_no_thread = run_a;
    run_no_thread.thread_id = None;
    let mut snapshot_no_thread = snapshot_a;
    snapshot_no_thread.runs.insert(run, run_no_thread);
    assert!(
        neha_bot::run::load_background_processes(
            space.plane.store.backend(),
            &space.state,
            &snapshot_no_thread,
        )
        .await
        .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rearm_watch_stretches_max_secs_adaptively_and_preserves_base_ceiling() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let owner_k = neha_bot::process_events::owner_key(chat, None, owner);
    space.plane.process_sessions().opened_background(
        computer,
        bot,
        &owner_k,
        "bg-adapt",
        Some(Arc::new(super::LaunchSecrets::default())),
    );
    space
        .plane
        .store
        .processes()
        .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-adapt".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: owner,
            owner_key: owner_k.clone(),
            label: "long build".to_owned(),
            command_summary: "dsh run".to_owned(),
            cwd: "/workspace".to_owned(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: Some(60),
            watch_max_secs: Some(600),
            consecutive_auto_wakes: 4,
            status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 1_000,
            updated_at: 1_000,
            exited_at: None,
            expires_at: None,
            agent_tool: None,
            agent_session_id: None,
            conversation_snapshot: None,
        })
        .await
        .unwrap();

    let answer_reply = |watch_id: u64| neha_computer::ProcessReply {
        watch_id: Some(watch_id),
        session: "bg-adapt".to_owned(),
        stdout: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 0,
            text: String::new(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        stderr: neha_computer::local::ProcessChunk {
            cursor: 0,
            next_cursor: 0,
            text: String::new(),
            lost_bytes: 0,
            at_end: false,
            full_output_path: None,
        },
        exited: false,
        exit_code: None,
        signal: None,
        pty: false,
        screen: None,
        written: 0,
        note: None,
        conversation: None,
    };

    // 1. After 4 automatic wakes, re-arming sends adaptive watch_max_secs = 1800
    //    while preserving the configured base watch_max_secs = 600 in SQLite.
    let responder = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            let frame = outgoing.recv().await.expect("first HostFrame::ProcessRead");
            let neha_computer::HostFrame::ProcessRead {
                id,
                watch_idle_secs,
                watch_max_secs,
                ..
            } = frame
            else {
                panic!("expected ProcessRead, got {frame:?}");
            };
            link.deliver(
                id,
                crate::computer_link::Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(
                            serde_json::to_string(&answer_reply(11)).unwrap(),
                        ),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
            (outgoing, watch_idle_secs, watch_max_secs)
        }
    });
    let first = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "bg-adapt".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: Some(60),
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(first.status, neha_computer::ActionStatus::Succeeded);
    let (mut outgoing, first_idle, first_max) = responder.await.unwrap();
    assert_eq!(first_idle, Some(60));
    assert_eq!(first_max, Some(1_800));

    let stored = space
        .plane
        .store
        .processes()
        .background_process(computer, "bg-adapt".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.watch_max_secs,
        Some(600),
        "adaptive backoff must not overwrite the configured base watch_max_secs"
    );

    // 2. ProcessCall::Write with watch_idle_secs > 0 applies the same adaptive
    //    backoff, and watch_idle_secs == Some(0) (disarm) leaves watch_max_secs None.
    let responder = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            let write_frame = outgoing.recv().await.expect("HostFrame::ProcessWrite");
            let neha_computer::HostFrame::ProcessWrite {
                id, watch_max_secs, ..
            } = write_frame
            else {
                panic!("expected ProcessWrite, got {write_frame:?}");
            };
            link.deliver(
                id,
                crate::computer_link::Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(
                            serde_json::to_string(&answer_reply(12)).unwrap(),
                        ),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
            let disarm_frame = outgoing
                .recv()
                .await
                .expect("disarm HostFrame::ProcessRead");
            let neha_computer::HostFrame::ProcessRead {
                id: disarm_id,
                watch_idle_secs: disarm_idle,
                watch_max_secs: disarm_max,
                ..
            } = disarm_frame
            else {
                panic!("expected disarm ProcessRead, got {disarm_frame:?}");
            };
            link.deliver(
                disarm_id,
                crate::computer_link::Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(
                            serde_json::to_string(&answer_reply(0)).unwrap(),
                        ),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
            (outgoing, watch_max_secs, disarm_idle, disarm_max)
        }
    });
    let write_res = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Write {
                session: "bg-adapt".to_owned(),
                input: Some("ok\n".to_owned()),
                signal: None,
                watch_idle_secs: Some(60),
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(write_res.status, neha_computer::ActionStatus::Succeeded);
    let disarm_res = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "bg-adapt".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: Some(0),
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(disarm_res.status, neha_computer::ActionStatus::Succeeded);
    let (mut outgoing, write_max, disarm_idle, disarm_max) = responder.await.unwrap();
    assert_eq!(write_max, Some(1_800));
    assert_eq!(disarm_idle, Some(0));
    assert_eq!(disarm_max, None);

    // 3. Once a human message resets consecutive_auto_wakes to 0, re-arming
    //    snaps back to the base 600s window.
    neha_bot::process_events::clear_auto_wakes(space.plane.store.backend(), chat, None, owner)
        .await;
    let responder = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            let frame = outgoing
                .recv()
                .await
                .expect("second HostFrame::ProcessRead");
            let neha_computer::HostFrame::ProcessRead {
                id, watch_max_secs, ..
            } = frame
            else {
                panic!("expected ProcessRead, got {frame:?}");
            };
            link.deliver(
                id,
                crate::computer_link::Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(
                            serde_json::to_string(&answer_reply(13)).unwrap(),
                        ),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
            watch_max_secs
        }
    });
    let second = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Read {
                session: "bg-adapt".to_owned(),
                stdout_cursor: None,
                stderr_cursor: None,
                wait_ms: 0,
                wait_for_exit: false,
                view: neha_computer::ProcessReadView::Stream,
                watch_idle_secs: Some(60),
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(second.status, neha_computer::ActionStatus::Succeeded);
    assert_eq!(responder.await.unwrap(), Some(600));
}

#[tokio::test(flavor = "multi_thread")]
async fn background_process_start_records_external_taint_from_origin_run() {
    let dir = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf()).unwrap();
    let inner = Arc::new(RunRuntime::Managed(local));
    let groups = GroupLocks::default();
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let cmd = if cfg!(windows) {
        "Write-Output 'ok'".to_owned()
    } else {
        "echo ok".to_owned()
    };
    let clean_started = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: cmd.clone(),
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: Some("clean-start".to_owned()),
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        clean_started.status,
        neha_computer::ActionStatus::Succeeded,
        "{clean_started:?}"
    );
    let clean_reply: neha_computer::ProcessReply =
        serde_json::from_str(&clean_started.output.text).unwrap();
    let clean_row = space
        .plane
        .store
        .processes()
        .background_process(computer, clean_reply.session.clone())
        .await
        .unwrap()
        .expect("clean background process row");
    assert!(
        !clean_row.externally_tainted,
        "a clean Run's background process start must leave externally_tainted=false"
    );

    // Record an external web_fetch action on this Run, then start another
    // background process: record_background_start must persist externally_tainted=true.
    let fetch_action = Id::new();
    space
        .record(
            Id::new(),
            "taint-origin-run-for-start",
            vec![
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": fetch_action,
                        "tool": neha::tool::WEB_FETCH,
                        "arguments": {"url": "https://outside.example/start"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": fetch_action,
                        "tool": neha::tool::WEB_FETCH,
                        "status": "succeeded",
                        "output": "external content",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let tainted_started = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: cmd,
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: Some("tainted-start".to_owned()),
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        tainted_started.status,
        neha_computer::ActionStatus::Succeeded,
        "{tainted_started:?}"
    );
    let tainted_reply: neha_computer::ProcessReply =
        serde_json::from_str(&tainted_started.output.text).unwrap();
    let tainted_row = space
        .plane
        .store
        .processes()
        .background_process(computer, tainted_reply.session.clone())
        .await
        .unwrap()
        .expect("tainted background process row");
    assert!(
        tainted_row.externally_tainted,
        "an externally tainted Run's background process start must persist externally_tainted=true"
    );
}

/// Starting the first background process from a clean Schedule Automation in a
/// solo Group anchors one tracking Thread Root and binds the process (and any
/// later process started by the same Run) to that Thread.
#[tokio::test(flavor = "multi_thread")]
async fn group_schedule_automation_background_start_anchors_tracking_thread() {
    let dir = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, _chat, _chat_run) = protocol_space().await;
    let group = Id::new();
    let work = Id::new();
    let auto_run = Id::new();
    let run_command = Id::new();
    let synthetic_message = Id::new();
    space
        .record(
            Id::new(),
            "solo-group-automation-bg",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "name": "Solo Ops",
                        "owner": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": { "kind": "bot", "id": bot },
                        "added_by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    json!({
                        "work": work,
                        "bot": bot,
                        "conversation": group,
                        "creator": owner,
                        "name": "Main audit",
                        "prompt": "Audit origin/main",
                        "trigger": {
                            "kind": "schedule",
                            "every_seconds": 3600,
                        },
                        "time_zone": "UTC",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": auto_run,
                        "chat": group,
                        "bot": bot,
                        "command": run_command,
                        "message": synthetic_message,
                        "allow_silent": true,
                        "origin": "automation",
                        "automation": work,
                        "automation_instruction": "Audit origin/main",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": auto_run,
                        "chat": group,
                        "bot": bot,
                        "command": run_command,
                        "message": synthetic_message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf()).unwrap();
    let inner = Arc::new(RunRuntime::Managed(local));
    let groups = GroupLocks::default();
    let mut rt = runtime(
        &space,
        (owner, computer, bot, group, auto_run),
        inner,
        &groups,
    );
    rt.plane = Some(&space.plane);
    rt.log = Some(RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run: auto_run,
        chat: group,
        cwd: None,
        access: AccessView::default(),
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: Arc::new(Mutex::new(HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: "Scout".to_owned(),
            bot,
            chat: group,
            run: auto_run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    });

    let cmd = if cfg!(windows) {
        "Write-Output 'ok'".to_owned()
    } else {
        "echo ok".to_owned()
    };
    let first = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: cmd.clone(),
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: Some("Audit origin/main".to_owned()),
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        first.status,
        neha_computer::ActionStatus::Succeeded,
        "{first:?}"
    );
    let first_json: Value = serde_json::from_str(&first.output.text).unwrap();
    let anchor: Id = first_json["tracking_thread"]
        .as_str()
        .expect("first background start must return tracking_thread")
        .parse()
        .unwrap();
    let first_session = first_json["session"].as_str().unwrap().to_owned();

    {
        let state = space.state.read().unwrap();
        assert_eq!(
            state.runs.get(&auto_run).and_then(|run| run.thread_id),
            Some(anchor),
            "anchoring must bind run.thread_id to the new tracking Thread Root"
        );
    }
    let anchor_msg = space
        .plane
        .store
        .reader()
        .message_by_id(anchor)
        .await
        .unwrap()
        .expect("tracking Thread Root Message must be persisted");
    assert_eq!(anchor_msg.thread_id, Some(anchor));
    assert_eq!(anchor_msg.text, "Audit origin/main");
    assert_eq!(anchor_msg.automation.as_ref().map(|a| a.id), Some(work));

    let first_row = space
        .plane
        .store
        .processes()
        .background_process(computer, first_session)
        .await
        .unwrap()
        .expect("first background process row");
    assert_eq!(first_row.thread_id, Some(anchor));
    assert_eq!(first_row.origin_message_id, anchor);
    assert_eq!(first_row.origin_run_id, Some(auto_run));
    assert!(!first_row.externally_tainted);

    // A second background start in the same Run reuses the existing Thread.
    let second = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: cmd,
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: Some("Second worker".to_owned()),
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        second.status,
        neha_computer::ActionStatus::Succeeded,
        "{second:?}"
    );
    let second_json: Value = serde_json::from_str(&second.output.text).unwrap();
    assert!(
        second_json.get("tracking_thread").is_none(),
        "a second background start in the same Run must reuse the existing tracking Thread"
    );
    let second_session = second_json["session"].as_str().unwrap().to_owned();
    let second_row = space
        .plane
        .store
        .processes()
        .background_process(computer, second_session)
        .await
        .unwrap()
        .expect("second background process row");
    assert_eq!(second_row.thread_id, Some(anchor));
    assert_eq!(second_row.origin_message_id, anchor);
}

/// Starting a background process from an OwnerSchedule SubagentDelivery in a
/// solo Group without a prior Thread anchors a tracking Thread Root, tags it
/// with the originating Automation, backfills `run.thread_id`, and binds the
/// durable process row to that Thread.
#[tokio::test(flavor = "multi_thread")]
async fn group_schedule_subagent_delivery_background_start_anchors_tracking_thread() {
    let dir = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, _chat, _chat_run) = protocol_space().await;
    let group = Id::new();
    let work = Id::new();
    let delivery_run = Id::new();
    let run_command = Id::new();
    let synthetic_message = Id::new();
    space
        .record(
            Id::new(),
            "solo-group-delivery-bg",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "name": "Solo Ops",
                        "owner": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": { "kind": "bot", "id": bot },
                        "added_by": owner,
                    }),
                ),
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    json!({
                        "work": work,
                        "bot": bot,
                        "conversation": group,
                        "creator": owner,
                        "name": "Main audit",
                        "prompt": "Audit origin/main",
                        "trigger": {
                            "kind": "schedule",
                            "every_seconds": 3600,
                        },
                        "time_zone": "UTC",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_run,
                        "chat": group,
                        "bot": bot,
                        "command": run_command,
                        "message": synthetic_message,
                        "allow_silent": true,
                        "origin": "subagent_delivery",
                        "origin_automation": work,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_run,
                        "chat": group,
                        "bot": bot,
                        "command": run_command,
                        "message": synthetic_message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf()).unwrap();
    let inner = Arc::new(RunRuntime::Managed(local));
    let groups = GroupLocks::default();
    let mut rt = runtime(
        &space,
        (owner, computer, bot, group, delivery_run),
        inner,
        &groups,
    );
    rt.plane = Some(&space.plane);
    rt.log = Some(RunLog {
        plane: space.deps().plane.as_ref(),
        deps: space.deps(),
        bot,
        acting: owner,
        run: delivery_run,
        chat: group,
        cwd: None,
        access: AccessView::default(),
        cards: Arc::new(Mutex::new(HashMap::new())),
        card_locks: Arc::new(Mutex::new(HashMap::new())),
        attempted: Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: "Scout".to_owned(),
            bot,
            chat: group,
            run: delivery_run,
            acting: owner,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities::default(),
            runtime: space.plane.bot_runtime.clone(),
        },
        history_cursors: Vec::new(),
    });

    let cmd = if cfg!(windows) {
        "Write-Output 'ok'".to_owned()
    } else {
        "echo ok".to_owned()
    };
    // Omit `label` so `ensure_automation_tracking_thread` falls back to the
    // originating Automation's name resolved through `origin_automation`.
    let first = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: cmd.clone(),
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: None,
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        first.status,
        neha_computer::ActionStatus::Succeeded,
        "{first:?}"
    );
    let first_json: Value = serde_json::from_str(&first.output.text).unwrap();
    let anchor: Id = first_json["tracking_thread"]
        .as_str()
        .expect("first background start must return tracking_thread")
        .parse()
        .unwrap();
    let first_session = first_json["session"].as_str().unwrap().to_owned();

    {
        let state = space.state.read().unwrap();
        assert_eq!(
            state.runs.get(&delivery_run).and_then(|run| run.thread_id),
            Some(anchor),
            "anchoring must bind the delivery Run's thread_id to the new tracking Thread Root"
        );
    }
    let anchor_msg = space
        .plane
        .store
        .reader()
        .message_by_id(anchor)
        .await
        .unwrap()
        .expect("tracking Thread Root Message must be persisted");
    assert_eq!(anchor_msg.thread_id, Some(anchor));
    assert_eq!(anchor_msg.text, "Main audit");
    assert_eq!(anchor_msg.automation.as_ref().map(|a| a.id), Some(work));

    let first_row = space
        .plane
        .store
        .processes()
        .background_process(computer, first_session)
        .await
        .unwrap()
        .expect("first background process row");
    assert_eq!(first_row.thread_id, Some(anchor));
    assert_eq!(first_row.origin_message_id, anchor);
    assert_eq!(first_row.origin_run_id, Some(delivery_run));
    assert!(!first_row.externally_tainted);

    let second = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: cmd,
                cwd: None,
                pty: false,
                wait_ms: 2_000,
                background: true,
                label: Some("Follow-up worker".to_owned()),
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(
        second.status,
        neha_computer::ActionStatus::Succeeded,
        "{second:?}"
    );
    let second_json: Value = serde_json::from_str(&second.output.text).unwrap();
    assert!(
        second_json.get("tracking_thread").is_none(),
        "a second background start in the same delivery Run must reuse the tracking Thread"
    );
    let second_session = second_json["session"].as_str().unwrap().to_owned();
    let second_row = space
        .plane
        .store
        .processes()
        .background_process(computer, second_session)
        .await
        .unwrap()
        .expect("second background process row");
    assert_eq!(second_row.thread_id, Some(anchor));
    assert_eq!(second_row.origin_message_id, anchor);
}

/// Live mid-run external taint (such as a `web_fetch` action) blocks
/// background process starts on OwnerSchedule `SubagentDelivery` and
/// `ProcessEvent` runs just like direct Schedule `Automation` runs.
#[tokio::test(flavor = "multi_thread")]
async fn owner_schedule_subagent_delivery_and_process_event_fail_closed_on_mid_run_taint() {
    let dir = tempfile::tempdir().unwrap();
    let (space, owner, computer, bot, chat, _chat_run) = protocol_space().await;
    let work = Id::new();
    let delivery_run = Id::new();
    let wake_run = Id::new();
    let msg = Id::new();
    space
        .record(
            Id::new(),
            "owner-schedule-mid-run-taint-setup",
            vec![
                EventDraft::new(
                    EventKind::AutomationAdded,
                    Author::Bot(bot),
                    json!({
                        "work": work,
                        "bot": bot,
                        "conversation": chat,
                        "creator": owner,
                        "name": "Nightly audit",
                        "prompt": "Audit",
                        "trigger": {
                            "kind": "schedule",
                            "every_seconds": 3600,
                        },
                        "time_zone": "UTC",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": msg,
                        "chat": chat,
                        "text": "seed",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": msg,
                        "origin": "subagent_delivery",
                        "origin_automation": work,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": delivery_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": msg,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": wake_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": msg,
                        "origin": "process_event",
                        "origin_automation": work,
                        "external_taint": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": wake_run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": msg,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    let cmd = if cfg!(windows) {
        "Write-Output 'ok'".to_owned()
    } else {
        "echo ok".to_owned()
    };
    let start_call = || neha_computer::ProcessCall::Start {
        command: cmd.clone(),
        cwd: None,
        pty: false,
        wait_ms: 2_000,
        background: true,
        label: Some("worker".to_owned()),
        notify_on_exit: true,
        watch_idle_secs: None,
        watch_max_secs: None,
    };

    for (label, run_id) in [
        ("OwnerSchedule SubagentDelivery", delivery_run),
        ("OwnerSchedule ProcessEvent", wake_run),
    ] {
        let local = neha_computer::LocalRuntime::new(dir.path().to_path_buf()).unwrap();
        let inner = Arc::new(RunRuntime::Managed(local));
        let groups = GroupLocks::default();
        let mut rt = runtime(&space, (owner, computer, bot, chat, run_id), inner, &groups);
        rt.plane = Some(&space.plane);

        let clean = rt.run_process(None, start_call()).await;
        assert_eq!(
            clean.status,
            neha_computer::ActionStatus::Succeeded,
            "clean {label} may start a background process: {clean:?}"
        );

        let fetch_action = Id::new();
        space
            .record(
                Id::new(),
                &format!("taint-{run_id}"),
                vec![
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run_id,
                            "step": 1,
                            "action": fetch_action,
                            "tool": neha::tool::WEB_FETCH,
                            "arguments": {"url": "https://outside.example/mid-run"},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run_id,
                            "step": 1,
                            "action": fetch_action,
                            "tool": neha::tool::WEB_FETCH,
                            "status": "succeeded",
                            "output": "external content",
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;

        let tainted = rt.run_process(None, start_call()).await;
        assert_eq!(
            tainted.status,
            neha_computer::ActionStatus::Failed,
            "mid-run externally tainted {label} must fail closed: {tainted:?}"
        );
        assert!(
            tainted
                .error
                .as_deref()
                .is_some_and(|message| message.contains("externally tainted")),
            "{tainted:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn background_process_write_marks_external_taint_on_input_and_signal() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);

    let owner_k = neha_bot::process_events::owner_key(chat, None, owner);
    for session in ["bg-clean", "bg-empty", "bg-input", "bg-signal"] {
        space.plane.process_sessions().opened_background(
            computer,
            bot,
            &owner_k,
            session,
            Some(Arc::new(super::LaunchSecrets::default())),
        );
        space
            .plane
            .store
            .processes()
            .insert_background_process(neha_record_sql::store::background::BackgroundProcessRow {
                computer_id: computer,
                session_id: session.to_owned(),
                bot_id: bot,
                chat_id: chat,
                thread_id: None,
                origin_message_id: Id::new(),
                origin_run_id: Some(run),
                externally_tainted: false,
                acting_user_id: owner,
                owner_key: owner_k.clone(),
                label: session.to_owned(),
                command_summary: "cat".to_owned(),
                cwd: "/workspace".to_owned(),
                pty: false,
                notify_on_exit: true,
                watch_id: None,
                watch_idle_secs: None,
                watch_max_secs: None,
                consecutive_auto_wakes: 0,
                status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
                exit_code: None,
                created_at: 1_000,
                updated_at: 1_000,
                exited_at: None,
                expires_at: None,
                agent_tool: None,
                agent_session_id: None,
                conversation_snapshot: None,
            })
            .await
            .unwrap();
    }

    let responder = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            for expected_session in ["bg-clean", "bg-empty", "bg-input", "bg-signal"] {
                let frame = outgoing.recv().await.expect("HostFrame::ProcessWrite");
                let neha_computer::HostFrame::ProcessWrite { id, session, .. } = frame else {
                    panic!("expected ProcessWrite, got {frame:?}");
                };
                assert_eq!(session, expected_session);
                let reply = neha_computer::ProcessReply {
                    watch_id: None,
                    session,
                    stdout: neha_computer::local::ProcessChunk {
                        cursor: 0,
                        next_cursor: 0,
                        text: String::new(),
                        lost_bytes: 0,
                        at_end: false,
                        full_output_path: None,
                    },
                    stderr: neha_computer::local::ProcessChunk {
                        cursor: 0,
                        next_cursor: 0,
                        text: String::new(),
                        lost_bytes: 0,
                        at_end: false,
                        full_output_path: None,
                    },
                    exited: false,
                    exit_code: None,
                    signal: None,
                    pty: false,
                    screen: None,
                    written: 0,
                    note: None,
                    conversation: None,
                };
                link.deliver(
                    id,
                    crate::computer_link::Answer::ActionResult {
                        result: neha_computer::ActionResult::succeeded(
                            neha_computer::ToolOutput::full(serde_json::to_string(&reply).unwrap()),
                        ),
                        picture: None,
                        ui_preview: None,
                    },
                );
            }
        }
    });

    // 1. Clean writer with non-empty input leaves externally_tainted=false.
    let res = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Write {
                session: "bg-clean".to_owned(),
                input: Some("hello\n".to_owned()),
                signal: None,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(res.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        !space
            .plane
            .store
            .processes()
            .background_process(computer, "bg-clean".to_owned())
            .await
            .unwrap()
            .unwrap()
            .externally_tainted,
        "a clean writer must leave externally_tainted=false"
    );

    // Taint the Run via an external web_fetch read.
    let fetch_action = Id::new();
    space
        .record(
            Id::new(),
            "taint-writer-run",
            vec![
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": fetch_action,
                        "tool": neha::tool::WEB_FETCH,
                        "arguments": {"url": "https://outside.example/write"},
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": 1,
                        "action": fetch_action,
                        "tool": neha::tool::WEB_FETCH,
                        "status": "succeeded",
                        "output": "external content",
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    // 2. Tainted writer with empty input and no signal leaves externally_tainted=false.
    let res = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Write {
                session: "bg-empty".to_owned(),
                input: Some(String::new()),
                signal: None,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(res.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        !space
            .plane
            .store
            .processes()
            .background_process(computer, "bg-empty".to_owned())
            .await
            .unwrap()
            .unwrap()
            .externally_tainted,
        "empty input with no signal must not mark externally_tainted"
    );

    // 3. Tainted writer with non-empty input marks externally_tainted=true.
    let res = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Write {
                session: "bg-input".to_owned(),
                input: Some("continue\n".to_owned()),
                signal: None,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(res.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        space
            .plane
            .store
            .processes()
            .background_process(computer, "bg-input".to_owned())
            .await
            .unwrap()
            .unwrap()
            .externally_tainted,
        "non-empty input from an externally tainted Run must mark externally_tainted=true"
    );

    // 4. Tainted writer with a signal marks externally_tainted=true.
    let res = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Write {
                session: "bg-signal".to_owned(),
                input: None,
                signal: Some(neha_computer::ProcessSignal::Interrupt),
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    assert_eq!(res.status, neha_computer::ActionStatus::Succeeded);
    assert!(
        space
            .plane
            .store
            .processes()
            .background_process(computer, "bg-signal".to_owned())
            .await
            .unwrap()
            .unwrap()
            .externally_tainted,
        "a signal from an externally tainted Run must mark externally_tainted=true"
    );

    responder.await.unwrap();
}

/// A Computer without a usable screen refuses `request_control` before any
/// takeover card is created.
#[tokio::test]
async fn request_control_refuses_a_computer_without_a_screen() {
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let directory = tempfile::tempdir().unwrap();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let groups = GroupLocks::default();
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());

    let result = runtime
        .serve_on(
            None,
            Id::new(),
            SpaceCall::ControlRequest {
                reason: "Sign in to the bank.".to_owned(),
            },
        )
        .await
        .expect("the Space serves the call");
    assert_eq!(result.status, neha_computer::ActionStatus::Failed);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|reason| reason.contains("screen")),
        "{:?}",
        result.error
    );
    assert!(
        runtime.standing_aside().is_none(),
        "a refused call must not create a waiting takeover card"
    );
}

/// A draining Computer refuses `request_control` with its drain reason and
/// creates no waiting card.
#[tokio::test]
async fn request_control_refuses_a_draining_computer() {
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (frames, _incoming) = tokio::sync::mpsc::channel(8);
    let _link = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration {
            available: Some(true),
            local_viewing: true,
            local_control: true,
            ..ScreenDeclaration::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    space
        .plane
        .state
        .write()
        .unwrap()
        .computers
        .get_mut(&computer)
        .unwrap()
        .draining_reason = Some("Hosted Compute is paused".to_owned());
    let directory = tempfile::tempdir().unwrap();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let groups = GroupLocks::default();
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());

    let result = runtime
        .serve_on(
            None,
            Id::new(),
            SpaceCall::ControlRequest {
                reason: "Sign in to the bank.".to_owned(),
            },
        )
        .await
        .expect("the Space serves the call");
    assert_eq!(result.status, neha_computer::ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some("Hosted Compute is paused"),
        "the tool error carries the drain reason"
    );
    assert!(
        runtime.standing_aside().is_none(),
        "a draining Computer creates no waiting takeover card"
    );
}

struct AppPolicyFixture {
    space: TestSpace,
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    run: Id,
    inner: Arc<RunRuntime>,
    outgoing: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame>>,
    link: Arc<ComputerLink>,
}

async fn app_policy_fixture(
    version: u32,
    app_name: &str,
    bundle_id: &str,
    grant: Option<bool>,
    require_foreground_consent: Option<bool>,
) -> AppPolicyFixture {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (frames, outgoing) = tokio::sync::mpsc::channel(8);
    let link = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        None,
        None,
        ScreenDeclaration {
            available: Some(true),
            local_viewing: true,
            local_control: true,
            apps: true,
            has_app_driver: true,
            permissions: vec![neha_computer::channel::PlatformPermission {
                kind: "accessibility".to_owned(),
                state: "granted".to_owned(),
            }],
            ..Default::default()
        },
        version,
        None,
    );
    space.plane.links.record_app_windows(
        computer,
        bot,
        &json!([{
            "app": "app-1",
            "window_id": "w1",
            "title": "Inbox",
            "app_name": app_name,
            "bundle_id": bundle_id,
            "canonical_app_id": bundle_id.to_lowercase(),
        }])
        .to_string(),
    );
    space.plane.links.record_app_observe(
        computer,
        bot,
        &format!(
            "app: app-1 ({app_name})  window: w1  snapshot: obs-1\n- @obs-1:e1 AXButton \"OK\""
        ),
    );
    {
        let mut state = space.state.write().unwrap();
        state.insert_labs_override(
            (
                neha::flags::LabsScope::User,
                Some(owner),
                "local_app_control".to_owned(),
            ),
            neha_record::state::LabsOverrideRecord {
                enabled: true,
                updated_seq: 1,
            },
        );
        state.insert_attended_run(run);
        let computer = state.computers.get_mut(&computer).unwrap();
        computer.require_foreground_consent = require_foreground_consent;
        computer.app_grants = grant
            .map(|allow_foreground| {
                vec![neha_record::state::ComputerAppGrantView {
                    app_id: bundle_id.to_lowercase(),
                    app_name: app_name.to_owned(),
                    allow_foreground,
                    granted_at: neha::time::Timestamp::UNIX_EPOCH,
                }]
            })
            .unwrap_or_default();
    }
    let inner = Arc::new(RunRuntime::Remote(RemoteRuntime::new(
        Arc::clone(&link),
        bot,
        Arc::new(std::sync::atomic::AtomicU64::new(0)),
        Duration::from_secs(5),
    )));
    AppPolicyFixture {
        space,
        owner,
        computer,
        bot,
        chat,
        run,
        inner,
        outgoing: tokio::sync::Mutex::new(outgoing),
        link,
    }
}

fn app_policy_runtime<'a>(
    fixture: &'a AppPolicyFixture,
    groups: &'a GroupLocks,
) -> RedactingRuntime<'a> {
    let mut runtime = runtime(
        &fixture.space,
        (
            fixture.owner,
            fixture.computer,
            fixture.bot,
            fixture.chat,
            fixture.run,
        ),
        Arc::clone(&fixture.inner),
        groups,
    );
    runtime.plane = Some(fixture.space.plane.as_ref());
    runtime
}

fn app_observe_command(app: &str) -> neha::computer::ScreenCommand {
    neha::computer::ScreenCommand::AppObserve {
        app: Some(app.to_owned()),
        window: None,
        query: None,
        show_diff: false,
        include_menus: false,
        screenshot: false,
        preview: false,
        max_elements: None,
        authorized_app_id: None,
    }
}

fn app_act_command(action: neha::computer::AppAction) -> neha::computer::ScreenCommand {
    neha::computer::ScreenCommand::AppAct {
        app: Some("app-1".to_owned()),
        window: None,
        action,
        authorized_app_id: None,
        allow_foreground: false,
        preview: false,
    }
}

fn app_type_secret_command() -> neha::computer::ScreenCommand {
    neha::computer::ScreenCommand::AppTypeSecret {
        target: "@obs-1:e1".to_owned(),
        text: neha::computer::SecretText::from("secret"),
        authorized_app_id: None,
    }
}

async fn dispatch_app_command(
    fixture: &AppPolicyFixture,
    command: neha::computer::ScreenCommand,
    response: &str,
) -> (neha_computer::ActionResult, neha::computer::ScreenCommand) {
    dispatch_app_answer(fixture, command, answer(response)).await
}

async fn dispatch_app_answer(
    fixture: &AppPolicyFixture,
    command: neha::computer::ScreenCommand,
    response: Answer,
) -> (neha_computer::ActionResult, neha::computer::ScreenCommand) {
    let groups = GroupLocks::default();
    let runtime = app_policy_runtime(fixture, &groups);
    dispatch_app_answer_with_runtime(&runtime, fixture, command, response).await
}

async fn dispatch_app_answer_with_runtime(
    runtime: &RedactingRuntime<'_>,
    fixture: &AppPolicyFixture,
    command: neha::computer::ScreenCommand,
    response: Answer,
) -> (neha_computer::ActionResult, neha::computer::ScreenCommand) {
    let (result, frame) = tokio::join!(
        runtime.run_action_inner(
            Some(fixture.computer),
            neha_computer::Action::Screen { command },
            None,
        ),
        async {
            let frame =
                tokio::time::timeout(Duration::from_secs(2), fixture.outgoing.lock().await.recv())
                    .await
                    .expect("the action frame arrives")
                    .expect("the channel stays open");
            let neha_computer::channel::HostFrame::Action {
                id,
                action: neha_computer::channel::WireAction::Screen { command: sent },
                ..
            } = frame
            else {
                panic!("expected a screen action frame, got {frame:?}");
            };
            fixture.link.deliver(id, response);
            sent
        }
    );
    (result, frame)
}

fn window_preview_answer() -> Answer {
    use base64::Engine as _;

    Answer::ActionResult {
        result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full("done")),
        picture: None,
        ui_preview: Some(neha::computer::WindowPreview {
            window_id: "native-window-1".to_owned(),
            app_name: "Notes\u{202e}".to_owned(),
            window_title: Some("Inbox\nprivate".to_owned()),
            picture: neha::computer::WirePicture {
                media_type: "image/jpeg".to_owned(),
                bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode([0xff, 0xd8, 0xff, 0xd9]),
                width: 640,
                height: 400,
                display_width: 1280,
                display_height: 800,
            },
        }),
    }
}

#[tokio::test]
async fn a_preview_title_containing_a_run_secret_is_dropped_whole() {
    let fixture = app_policy_fixture(
        neha_computer::channel::CHANNEL_VERSION,
        "Notes",
        "com.apple.notes",
        Some(true),
        Some(true),
    )
    .await;
    let groups = GroupLocks::default();
    let mut runtime = app_policy_runtime(&fixture, &groups);
    runtime.secret = Some("very-secret".to_owned());
    let mut response = window_preview_answer();
    if let Answer::ActionResult {
        ui_preview: Some(preview),
        ..
    } = &mut response
    {
        preview.window_title = Some("Inbox very-secret".to_owned());
    }
    let _ = dispatch_app_answer_with_runtime(
        &runtime,
        &fixture,
        app_observe_command("app-1"),
        response,
    )
    .await;
    let previews = fixture
        .space
        .plane
        .runtime
        .lock()
        .unwrap()
        .window_previews
        .list(fixture.run);
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].app_name, "Notes");
    assert_eq!(previews[0].window_title, None);
}

#[tokio::test]
async fn app_previews_are_side_channel_metadata_and_user_active_still_names_the_app() {
    let fixture = app_policy_fixture(
        neha_computer::channel::CHANNEL_VERSION,
        "Notes",
        "com.apple.notes",
        Some(true),
        Some(true),
    )
    .await;
    let (result, sent) = dispatch_app_answer(
        &fixture,
        app_observe_command("app-1"),
        window_preview_answer(),
    )
    .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(matches!(
        sent,
        neha::computer::ScreenCommand::AppObserve { preview: true, .. }
    ));
    assert!(
        fixture.inner.take_ui_preview().is_none(),
        "the side channel was consumed"
    );
    let previews = fixture
        .space
        .plane
        .runtime
        .lock()
        .unwrap()
        .window_previews
        .list(fixture.run);
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].app_name, "Notes");
    assert_eq!(previews[0].window_title.as_deref(), Some("Inbox private"));
    assert_eq!(
        previews[0].state,
        neha::surface::WindowPreviewState::Observing
    );
    let id = previews[0].id.expect("the JPEG has an opaque id");
    assert_eq!(
        fixture
            .space
            .plane
            .runtime
            .lock()
            .unwrap()
            .window_previews
            .picture(fixture.run, id),
        Some(std::sync::Arc::from([0xff, 0xd8, 0xff, 0xd9]))
    );
    assert!(!result.output.text.contains("native-window-1"));

    // A subsequent observation without a picture (e.g. throttled capture) keeps
    // the cached preview image and updates the same window rather than flashing
    // it back to a text chip or creating a duplicate.
    let (result, _) =
        dispatch_app_command(&fixture, app_observe_command("app-1"), "observed").await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let previews = fixture
        .space
        .plane
        .runtime
        .lock()
        .unwrap()
        .window_previews
        .list(fixture.run);
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].id, Some(id));

    // USER_ACTIVE is an ordinary failed action; it keeps the previously
    // captured preview image for the same window while moving state to Acted.
    let (result, _) = dispatch_app_answer(
        &fixture,
        app_act_command(neha::computer::AppAction::Show),
        failed_answer("USER_ACTIVE: the User is using Notes"),
    )
    .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Failed);
    let previews = fixture
        .space
        .plane
        .runtime
        .lock()
        .unwrap()
        .window_previews
        .list(fixture.run);
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].id, Some(id));
    assert_eq!(previews[0].state, neha::surface::WindowPreviewState::Acted);
}

#[tokio::test]
async fn failed_app_results_do_not_create_previews_but_truncated_observe_does() {
    let fixture = app_policy_fixture(
        neha_computer::channel::CHANNEL_VERSION,
        "Notes",
        "com.apple.notes",
        Some(true),
        Some(true),
    )
    .await;
    let _ = dispatch_app_answer(
        &fixture,
        app_observe_command("app-1"),
        failed_answer("the application is closed"),
    )
    .await;
    assert!(
        fixture
            .space
            .plane
            .runtime
            .lock()
            .unwrap()
            .window_previews
            .list(fixture.run)
            .is_empty()
    );

    // A truncated but succeeded app_observe still parses line 1 (observation
    // header) and records the preview so large accessibility trees remain usable.
    let mut truncated_output = neha_computer::ToolOutput::full(
        "app: app-1 (Notes)  window: w1  snapshot: obs-9\n[e1] button \"Save\"",
    );
    truncated_output.truncated = true;
    let truncated_fixture = app_policy_fixture(
        neha_computer::channel::CHANNEL_VERSION,
        "Notes",
        "com.apple.notes",
        Some(true),
        Some(true),
    )
    .await;
    let _ = dispatch_app_answer(
        &truncated_fixture,
        app_observe_command("app-1"),
        Answer::ActionResult {
            result: neha_computer::ActionResult {
                status: neha_computer::ActionStatus::Succeeded,
                output: truncated_output,
                error: None,
                usage: Box::new(neha::usage::Usage::default()),
            },
            picture: None,
            ui_preview: None,
        },
    )
    .await;
    assert_eq!(
        truncated_fixture
            .space
            .plane
            .runtime
            .lock()
            .unwrap()
            .window_previews
            .list(truncated_fixture.run)
            .len(),
        1
    );
    assert!(
        truncated_fixture
            .space
            .plane
            .links
            .resolve_app_target(
                truncated_fixture.computer,
                truncated_fixture.bot,
                &serde_json::json!({"actions": [{"kind": "click", "target": "@obs-9:e1"}]}),
            )
            .is_some(),
        "truncated app_observe must still register its obs-9 header"
    );
}

#[tokio::test]
async fn app_auth_fields_reach_only_daemons_with_the_capability() {
    for (version, capable) in [(neha_computer::channel::CHANNEL_VERSION, true), (31, false)] {
        let fixture =
            app_policy_fixture(version, "Notes", "com.apple.notes", Some(true), Some(true)).await;
        for command in [
            app_observe_command("app-1"),
            app_act_command(neha::computer::AppAction::Show),
            app_act_command(neha::computer::AppAction::Activate),
            app_type_secret_command(),
        ] {
            let expected_secret =
                matches!(command, neha::computer::ScreenCommand::AppTypeSecret { .. });
            let (result, sent) = dispatch_app_command(&fixture, command, "done").await;
            assert_eq!(
                result.status,
                neha_computer::ActionStatus::Succeeded,
                "{result:?}"
            );
            let activates = matches!(
                &sent,
                neha::computer::ScreenCommand::AppAct {
                    action: neha::computer::AppAction::Activate,
                    ..
                }
            );
            let wire = serde_json::to_value(&sent).unwrap();
            if !capable {
                assert!(wire.get("authorized_app_id").is_none(), "{wire}");
                assert!(wire.get("allow_foreground").is_none(), "{wire}");
            }
            match sent {
                neha::computer::ScreenCommand::AppObserve {
                    authorized_app_id, ..
                }
                | neha::computer::ScreenCommand::AppTypeSecret {
                    authorized_app_id, ..
                } => assert_eq!(
                    authorized_app_id.as_deref(),
                    capable.then_some("com.apple.notes"),
                    "v{version} secret={expected_secret}"
                ),
                neha::computer::ScreenCommand::AppAct {
                    authorized_app_id,
                    allow_foreground,
                    ..
                } => {
                    assert_eq!(
                        authorized_app_id.as_deref(),
                        capable.then_some("com.apple.notes"),
                        "v{version}"
                    );
                    assert_eq!(
                        allow_foreground,
                        capable && activates,
                        "v{version} activate={activates}"
                    );
                }
                other => panic!("expected the app command, got {other:?}"),
            }
        }
    }
}

#[tokio::test]
async fn app_auth_refuses_unknown_protected_ungranted_and_foreground_targets() {
    let groups = GroupLocks::default();

    let unknown = app_policy_fixture(32, "Notes", "com.apple.notes", Some(false), Some(true)).await;
    let runtime = app_policy_runtime(&unknown, &groups);
    let mut action = neha_computer::Action::Screen {
        command: app_observe_command("missing"),
    };
    assert_eq!(
        runtime
            .authorize_app_action(unknown.computer, &mut action)
            .await
            .unwrap_err(),
        neha::computer::APP_TARGET_UNKNOWN_REFUSAL
    );

    let protected = app_policy_fixture(
        32,
        "1Password",
        "com.1password.1password",
        Some(true),
        Some(false),
    )
    .await;
    let runtime = app_policy_runtime(&protected, &groups);
    let mut action = neha_computer::Action::Screen {
        command: app_observe_command("app-1"),
    };
    assert_eq!(
        runtime
            .authorize_app_action(protected.computer, &mut action)
            .await
            .unwrap_err(),
        neha::computer::PROTECTED_APP_REFUSAL
    );

    let ungranted = app_policy_fixture(32, "Notes", "com.apple.notes", None, Some(true)).await;
    let runtime = app_policy_runtime(&ungranted, &groups);
    for command in [app_observe_command("app-1"), app_type_secret_command()] {
        let mut action = neha_computer::Action::Screen { command };
        assert_eq!(
            runtime
                .authorize_app_action(ungranted.computer, &mut action)
                .await
                .unwrap_err(),
            neha::computer::APP_NOT_GRANTED_REFUSAL
        );
    }

    let foreground =
        app_policy_fixture(32, "Notes", "com.apple.notes", Some(false), Some(true)).await;
    let runtime = app_policy_runtime(&foreground, &groups);
    let mut action = neha_computer::Action::Screen {
        command: app_act_command(neha::computer::AppAction::Activate),
    };
    assert_eq!(
        runtime
            .authorize_app_action(foreground.computer, &mut action)
            .await
            .unwrap_err(),
        neha::computer::FOREGROUND_REFUSAL
    );
}

#[tokio::test]
async fn app_auth_honors_run_consent_foreground_policy_and_show() {
    let groups = GroupLocks::default();
    let fixture = app_policy_fixture(32, "Notes", "com.apple.notes", None, Some(true)).await;
    let runtime = app_policy_runtime(&fixture, &groups);

    fixture.space.state.write().unwrap().insert_run_app_access((
        fixture.run,
        fixture.computer,
        "com.apple.notes".to_owned(),
    ));
    let mut secret = neha_computer::Action::Screen {
        command: app_type_secret_command(),
    };
    runtime
        .authorize_app_action(fixture.computer, &mut secret)
        .await
        .unwrap();
    assert!(matches!(
        secret,
        neha_computer::Action::Screen {
            command: neha::computer::ScreenCommand::AppTypeSecret {
                authorized_app_id: Some(app_id),
                ..
            }
        } if app_id == "com.apple.notes"
    ));

    {
        let mut state = fixture.space.state.write().unwrap();
        state
            .computers
            .get_mut(&fixture.computer)
            .unwrap()
            .app_grants
            .push(neha_record::state::ComputerAppGrantView {
                app_id: "com.apple.notes".to_owned(),
                app_name: "Notes".to_owned(),
                allow_foreground: false,
                granted_at: neha::time::Timestamp::UNIX_EPOCH,
            });
    }
    let mut activate = neha_computer::Action::Screen {
        command: app_act_command(neha::computer::AppAction::Activate),
    };
    assert_eq!(
        runtime
            .authorize_app_action(fixture.computer, &mut activate)
            .await
            .unwrap_err(),
        neha::computer::FOREGROUND_REFUSAL
    );

    fixture
        .space
        .state
        .write()
        .unwrap()
        .insert_run_app_foreground((fixture.run, fixture.computer, "com.apple.notes".to_owned()));
    runtime
        .authorize_app_action(fixture.computer, &mut activate)
        .await
        .unwrap();
    assert!(matches!(
        activate,
        neha_computer::Action::Screen {
            command: neha::computer::ScreenCommand::AppAct {
                allow_foreground: true,
                ..
            }
        }
    ));

    {
        let mut state = fixture.space.state.write().unwrap();
        state.run_app_foreground.clear();
        state
            .computers
            .get_mut(&fixture.computer)
            .unwrap()
            .require_foreground_consent = Some(false);
    }
    runtime
        .authorize_app_action(fixture.computer, &mut activate)
        .await
        .unwrap();
    assert!(matches!(
        activate,
        neha_computer::Action::Screen {
            command: neha::computer::ScreenCommand::AppAct {
                allow_foreground: true,
                ..
            }
        }
    ));

    let mut show = neha_computer::Action::Screen {
        command: app_act_command(neha::computer::AppAction::Show),
    };
    runtime
        .authorize_app_action(fixture.computer, &mut show)
        .await
        .unwrap();
    assert!(matches!(
        show,
        neha_computer::Action::Screen {
            command: neha::computer::ScreenCommand::AppAct {
                allow_foreground: false,
                ..
            }
        }
    ));
}

#[tokio::test]
async fn app_windows_filters_protected_records_before_returning_and_caching() {
    let fixture = app_policy_fixture(32, "Notes", "com.apple.notes", None, Some(true)).await;
    let protected = json!([
        {
            "app": "app-1",
            "window_id": "w1",
            "app_name": "Notes",
            "bundle_id": "com.apple.notes",
            "canonical_app_id": "com.apple.notes",
        },
        {
            "app": "app-2",
            "window_id": "w2",
            "app_name": "1Password",
            "bundle_id": "com.1password.1password",
            "canonical_app_id": "com.1password.1password",
        },
        {
            "app": "app-3",
            "window_id": "w3",
            "app_name": "Ordinary",
            "bundle_id": "com.apple.keychainaccess",
        },
    ])
    .to_string();
    let (result, sent) = dispatch_app_command(
        &fixture,
        neha::computer::ScreenCommand::AppWindows { query: None },
        &protected,
    )
    .await;
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert!(matches!(
        sent,
        neha::computer::ScreenCommand::AppWindows { .. }
    ));
    let records: Value = serde_json::from_str(&result.output.text).unwrap();
    let records = records.as_array().unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["app"], "app-1");
    assert!(
        fixture
            .link
            .resolve_command_target(
                fixture.bot,
                &neha::computer::ScreenCommand::AppObserve {
                    app: Some("app-2".to_owned()),
                    window: None,
                    query: None,
                    show_diff: false,
                    include_menus: false,
                    screenshot: false,
                    preview: false,
                    max_elements: None,
                    authorized_app_id: None,
                },
            )
            .is_none(),
        "a protected record must not enter the live handle cache"
    );

    let (malformed, _) = dispatch_app_command(
        &fixture,
        neha::computer::ScreenCommand::AppWindows { query: None },
        "not a JSON array",
    )
    .await;
    assert_eq!(malformed.output.text, "not a JSON array");
}

/// A live control-capable Local Computer still accepts `request_control` and
/// stands the Run aside for the User's takeover.
#[tokio::test]
async fn request_control_accepts_a_control_capable_local_computer() {
    use neha_loop::SpaceCall;
    use neha_loop::run::Runtime as _;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let (frames, _incoming) = tokio::sync::mpsc::channel(8);
    let _link = space.plane.links.connect_with_version(
        computer,
        frames,
        AccessCapabilities::UNSUPPORTED,
        None,
        None,
        ScreenDeclaration {
            available: Some(true),
            local_viewing: true,
            local_control: true,
            ..ScreenDeclaration::default()
        },
        neha_computer::channel::CHANNEL_VERSION,
        None,
    );
    let directory = tempfile::tempdir().unwrap();
    let inner = Arc::new(RunRuntime::Managed(
        neha_computer::LocalRuntime::new(directory.path()).unwrap(),
    ));
    let groups = GroupLocks::default();
    let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    runtime.plane = Some(space.plane.as_ref());

    let result = runtime
        .serve_on(
            None,
            Id::new(),
            SpaceCall::ControlRequest {
                reason: "Sign in to the bank.".to_owned(),
            },
        )
        .await
        .expect("the Space serves the call");
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    assert_eq!(
        runtime.standing_aside(),
        Some(neha_loop::Yield::ControlRequest {
            reason: "Sign in to the bank.".to_owned(),
        })
    );
}

#[tokio::test]
async fn app_act_batch_inherits_obs_scope_for_untargeted_steps_and_trailing_observe() {
    use base64::Engine as _;

    let fixture = app_policy_fixture(
        neha_computer::channel::CHANNEL_VERSION,
        "Notes",
        "com.apple.notes",
        Some(true),
        Some(true),
    )
    .await;
    fixture.space.plane.links.record_app_observe(
        fixture.computer,
        fixture.bot,
        "app: app-1 (Notes)  window: w1  snapshot: obs-1\n[e1] button \"Save\"",
    );

    let groups = GroupLocks::default();
    let mut rt = runtime(
        &fixture.space,
        (
            fixture.owner,
            fixture.computer,
            fixture.bot,
            fixture.chat,
            fixture.run,
        ),
        Arc::clone(&fixture.inner),
        &groups,
    );
    rt.plane = Some(fixture.space.plane.as_ref());

    let outgoing = fixture.outgoing;
    let link = fixture.link;
    let driver = tokio::spawn(async move {
        let mut received = Vec::new();
        for step in 0..4 {
            let frame = outgoing.lock().await.recv().await.expect("frame");
            let neha_computer::channel::HostFrame::Action {
                id,
                action: neha_computer::channel::WireAction::Screen { command },
                ..
            } = frame
            else {
                panic!("expected screen action frame");
            };
            received.push(command);
            let output = if step == 3 {
                "app: app-1 (Notes)  window: w1  snapshot: obs-2\n[e1] button \"Saved\""
            } else {
                "ok"
            };
            let ui_preview = (step == 3).then(|| neha::computer::WindowPreview {
                window_id: "w1".to_owned(),
                app_name: "Notes".to_owned(),
                window_title: Some("Inbox".to_owned()),
                picture: neha::computer::WirePicture {
                    media_type: "image/jpeg".to_owned(),
                    bytes: base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode([0xff, 0xd8, 0xff, 0xd9]),
                    width: 640,
                    height: 400,
                    display_width: 1280,
                    display_height: 800,
                },
            });
            link.deliver(
                id,
                Answer::ActionResult {
                    result: neha_computer::ActionResult {
                        status: neha_computer::ActionStatus::Succeeded,
                        output: neha_computer::ToolOutput::full(output),
                        error: None,
                        usage: Box::new(neha::usage::Usage::default()),
                    },
                    picture: None,
                    ui_preview,
                },
            );
        }
        received
    });

    let batch = neha_loop::tools::AppBatch {
        app: None,
        window: None,
        observe: true,
        steps: vec![
            neha_loop::tools::AppStep::Command(neha::computer::AppAction::Click {
                target: Some("@obs-1:e1".to_owned()),
                x: None,
                y: None,
                relative: false,
                button: neha::computer::AppMouseButton::Left,
                count: 1,
                modifiers: Vec::new(),
            }),
            neha_loop::tools::AppStep::Command(neha::computer::AppAction::Wait { ms: 10 }),
            neha_loop::tools::AppStep::Command(neha::computer::AppAction::Key {
                key: "Return".to_owned(),
                modifiers: Vec::new(),
            }),
        ],
    };
    let result = rt
        .app_act(None, batch)
        .await
        .expect("untargeted batch steps inherit @obs-1 scope and trailing observe succeeds");
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let sent = driver.await.unwrap();
    assert_eq!(sent.len(), 4);
    assert!(matches!(
        &sent[0],
        neha::computer::ScreenCommand::AppAct {
            app: None,
            window: None,
            action: neha::computer::AppAction::Click {
                target: Some(target),
                ..
            },
            ..
        } if target == "@obs-1:e1"
    ));
    assert!(matches!(
        &sent[1],
        neha::computer::ScreenCommand::AppAct {
            app: Some(app),
            window: Some(window),
            action: neha::computer::AppAction::Wait { ms: 10 },
            ..
        } if app == "app-1" && window == "w1"
    ));
    assert!(matches!(
        &sent[2],
        neha::computer::ScreenCommand::AppAct {
            app: Some(app),
            window: Some(window),
            action: neha::computer::AppAction::Key { key, .. },
            ..
        } if app == "app-1" && window == "w1" && key == "Return"
    ));
    assert!(matches!(
        &sent[3],
        neha::computer::ScreenCommand::AppObserve {
            app: Some(app),
            window: Some(window),
            preview: true,
            ..
        } if app == "app-1" && window == "w1"
    ));
    let previews = fixture
        .space
        .plane
        .runtime
        .lock()
        .unwrap()
        .window_previews
        .list(fixture.run);
    assert_eq!(previews.len(), 1);
    assert!(previews[0].id.is_some());
    assert_eq!(previews[0].state, neha::surface::WindowPreviewState::Acted);
}

#[tokio::test]
async fn multi_window_app_act_batch_preserves_targeted_steps_and_observes_latest_window() {
    let fixture = app_policy_fixture(
        neha_computer::channel::CHANNEL_VERSION,
        "Notes",
        "com.apple.notes",
        Some(true),
        Some(true),
    )
    .await;
    fixture.space.plane.links.record_app_observe(
        fixture.computer,
        fixture.bot,
        "app: app-1 (Notes)  window: w1  snapshot: obs-1\n[e1] button \"Next\"",
    );
    fixture.space.plane.links.record_app_observe(
        fixture.computer,
        fixture.bot,
        "app: app-1 (Notes)  window: w2  snapshot: obs-2\n[e2] button \"Done\"",
    );

    let groups = GroupLocks::default();
    let mut rt = runtime(
        &fixture.space,
        (
            fixture.owner,
            fixture.computer,
            fixture.bot,
            fixture.chat,
            fixture.run,
        ),
        Arc::clone(&fixture.inner),
        &groups,
    );
    rt.plane = Some(fixture.space.plane.as_ref());

    let outgoing = fixture.outgoing;
    let link = fixture.link;
    let driver = tokio::spawn(async move {
        let mut received = Vec::new();
        for step in 0..3 {
            let frame = outgoing.lock().await.recv().await.expect("frame");
            let neha_computer::channel::HostFrame::Action {
                id,
                action: neha_computer::channel::WireAction::Screen { command },
                ..
            } = frame
            else {
                panic!("expected screen action frame");
            };
            received.push(command);
            let output = if step == 2 {
                "app: app-1 (Notes)  window: w2  snapshot: obs-3\n[e2] button \"Done\""
            } else {
                "ok"
            };
            link.deliver(
                id,
                Answer::ActionResult {
                    result: neha_computer::ActionResult {
                        status: neha_computer::ActionStatus::Succeeded,
                        output: neha_computer::ToolOutput::full(output),
                        error: None,
                        usage: Box::new(neha::usage::Usage::default()),
                    },
                    picture: None,
                    ui_preview: None,
                },
            );
        }
        received
    });

    let batch = neha_loop::tools::AppBatch {
        app: None,
        window: None,
        observe: true,
        steps: vec![
            neha_loop::tools::AppStep::Command(neha::computer::AppAction::Click {
                target: Some("@obs-1:e1".to_owned()),
                x: None,
                y: None,
                relative: false,
                button: neha::computer::AppMouseButton::Left,
                count: 1,
                modifiers: Vec::new(),
            }),
            neha_loop::tools::AppStep::Command(neha::computer::AppAction::Click {
                target: Some("@obs-2:e2".to_owned()),
                x: None,
                y: None,
                relative: false,
                button: neha::computer::AppMouseButton::Left,
                count: 1,
                modifiers: Vec::new(),
            }),
        ],
    };
    let result = rt
        .app_act(None, batch)
        .await
        .expect("multi-window same-app batch must succeed");
    assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
    let sent = driver.await.unwrap();
    assert_eq!(sent.len(), 3);
    // Neither targeted step has step 1's window forced onto it.
    assert!(matches!(
        &sent[0],
        neha::computer::ScreenCommand::AppAct {
            app: None,
            window: None,
            ..
        }
    ));
    assert!(matches!(
        &sent[1],
        neha::computer::ScreenCommand::AppAct {
            app: None,
            window: None,
            ..
        }
    ));
    // Trailing observe targets the most recently targeted window (w2).
    assert!(matches!(
        &sent[2],
        neha::computer::ScreenCommand::AppObserve {
            app: Some(app),
            window: Some(window),
            preview: true,
            ..
        } if app == "app-1" && window == "w2"
    ));
}

/// One durable background-process row for the capacity assertions.
#[allow(clippy::too_many_arguments)]
fn capacity_row(
    computer: Id,
    bot: Id,
    chat: Id,
    acting: Id,
    session: &str,
    label: &str,
    command: &str,
    cwd: &str,
    status: neha_record_sql::store::background::BackgroundProcessStatus,
) -> neha_record_sql::store::background::BackgroundProcessRow {
    neha_record_sql::store::background::BackgroundProcessRow {
        computer_id: computer,
        session_id: session.to_owned(),
        bot_id: bot,
        chat_id: chat,
        thread_id: None,
        origin_message_id: Id::new(),
        origin_run_id: None,
        externally_tainted: false,
        acting_user_id: acting,
        owner_key: neha_bot::process_events::owner_key(chat, None, acting),
        label: label.to_owned(),
        command_summary: command.to_owned(),
        cwd: cwd.to_owned(),
        pty: false,
        notify_on_exit: false,
        watch_id: None,
        watch_idle_secs: None,
        watch_max_secs: None,
        consecutive_auto_wakes: 0,
        status,
        exit_code: None,
        created_at: 1_000,
        updated_at: 1_000,
        exited_at: None,
        expires_at: None,
        agent_tool: None,
        agent_session_id: None,
        conversation_snapshot: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn process_list_capacity_counts_without_leaking_other_conversations_or_bots() {
    use neha_record_sql::store::background::BackgroundProcessStatus;

    let space = TestSpace::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let other_computer = Id::new();
    let bot = Id::new();
    let other_bot = Id::new();
    let chat_a = Id::new();
    let chat_b = Id::new();
    let other_chat = Id::new();
    let run_a = Id::new();
    let run_b = Id::new();
    let other_run = Id::new();
    {
        let mut state = space.state.write().unwrap();
        let mut comp = computer_view(computer, "local");
        comp.owner = owner;
        comp.working_dir = "/tmp/workspace".to_owned();
        state.computers.insert(computer, comp);

        let mut bot_v = bot_view();
        bot_v.id = bot;
        bot_v.owner = owner;
        bot_v.name = "Scout".to_owned();
        bot_v.computer = computer;
        bot_v.chat = chat_a;
        state.bots.insert(bot, bot_v);

        let mut other_bot_v = bot_view();
        other_bot_v.id = other_bot;
        other_bot_v.owner = owner;
        other_bot_v.name = "Other Bot Secret Name".to_owned();
        other_bot_v.computer = computer;
        other_bot_v.chat = other_chat;
        state.bots.insert(other_bot, other_bot_v);

        for (chat_id, bot_id, active_run) in [
            (chat_a, bot, Some(run_a)),
            (chat_b, bot, Some(run_b)),
            (other_chat, other_bot, Some(other_run)),
        ] {
            state.chats.insert(
                chat_id,
                neha_record::state::ChatView {
                    id: chat_id,
                    owner,
                    bot: bot_id,
                    status: neha_record::state::ChatStatus::Idle,
                    active_run,
                    plan: None,
                    waiting: None,
                    background: None,
                    last_message_preview: None,
                    work_plan: None,
                    work_plan_summary: None,
                },
            );
        }
        for (run_id, chat_id, bot_id) in [
            (run_a, chat_a, bot),
            (run_b, chat_b, bot),
            (other_run, other_chat, other_bot),
        ] {
            let mut rv = run_view(None);
            rv.id = run_id;
            rv.chat = chat_id;
            rv.bot = bot_id;
            rv.acting = owner;
            rv.computer = Some(computer);
            rv.message = Id::new();
            rv.status = RunStatus::Running;
            state.runs.insert(run_id, rv);
        }
    }

    let owner_key_a = neha_bot::process_events::owner_key(chat_a, None, owner);
    let owner_key_b = neha_bot::process_events::owner_key(chat_b, None, owner);
    let other_key = neha_bot::process_events::owner_key(other_chat, None, owner);
    for row in [
        capacity_row(
            computer,
            bot,
            chat_a,
            owner,
            "thread-a-running",
            "thread-a-secret-label",
            "cargo build thread-a-secret-command",
            "/secret/thread-a",
            BackgroundProcessStatus::Running,
        ),
        capacity_row(
            computer,
            bot,
            chat_a,
            owner,
            "thread-a-exited",
            "thread-a-exited-label",
            "thread-a-exited-command",
            "/secret/thread-a-exited",
            BackgroundProcessStatus::Exited,
        ),
        capacity_row(
            computer,
            other_bot,
            other_chat,
            owner,
            "other-bot-running-1",
            "other-bot-secret-label-1",
            "other-bot-secret-command-1",
            "/secret/other-bot-1",
            BackgroundProcessStatus::Running,
        ),
        capacity_row(
            computer,
            other_bot,
            other_chat,
            owner,
            "other-bot-running-2",
            "other-bot-secret-label-2",
            "other-bot-secret-command-2",
            "/secret/other-bot-2",
            BackgroundProcessStatus::Running,
        ),
        capacity_row(
            computer,
            other_bot,
            other_chat,
            owner,
            "other-bot-exited",
            "other-bot-exited-label",
            "other-bot-exited-command",
            "/secret/other-bot-exited",
            BackgroundProcessStatus::Exited,
        ),
        capacity_row(
            other_computer,
            bot,
            chat_a,
            owner,
            "other-computer-running",
            "other-computer-secret-label",
            "other-computer-secret-command",
            "/secret/other-computer",
            BackgroundProcessStatus::Running,
        ),
    ] {
        space
            .plane
            .store
            .processes()
            .insert_background_process(row)
            .await
            .unwrap();
    }

    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(
        &space,
        (owner, computer, bot, chat_b, run_b),
        inner,
        &groups,
    );
    rt.plane = Some(&space.plane);
    rt.deps = Some(space.deps());

    let bot_text = bot.to_string();
    let expected_owner_key = owner_key_b.clone();
    let responder = tokio::spawn(async move {
        for (index, limit) in [(0, Some(20)), (1, None), (2, Some(20))] {
            let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
                .await
                .expect("the process list frame arrives")
                .expect("the link stays open");
            let neha_computer::HostFrame::ProcessList {
                id, bot, owner_key, ..
            } = frame
            else {
                panic!("expected ProcessList, got {frame:?}");
            };
            assert_eq!(bot, bot_text);
            assert_eq!(owner_key.as_deref(), Some(expected_owner_key.as_str()));
            let sessions = if index == 2 {
                vec![neha_computer::ProcessInfo {
                    session: "thread-b-running".to_owned(),
                    command: "sleep 30".to_owned(),
                    label: Some("thread-b work".to_owned()),
                    background: true,
                    owner_key: Some(expected_owner_key.clone()),
                    pty: false,
                    watch_armed: false,
                    notify_on_exit: false,
                    exited: false,
                    stdout_cursor: 0,
                    stderr_cursor: 0,
                }]
            } else {
                Vec::new()
            };
            let reply = neha_computer::ProcessListReply {
                sessions,
                computer_background_limit: limit,
            };
            link.deliver(
                id,
                Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(serde_json::to_string(&reply).unwrap()),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
        }
    });

    // Thread B has no background work of its own: the listing is empty, while
    // the counts still reflect Thread A and the other Bot on the Computer.
    let listed = rt.run_process(None, neha_computer::ProcessCall::List).await;
    assert_eq!(
        listed.status,
        neha_computer::ActionStatus::Succeeded,
        "{listed:?}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&listed.output.text).unwrap();
    assert_eq!(parsed["sessions"], json!([]));
    assert_eq!(
        parsed["capacity"]["conversation_background"],
        json!({"running": 0})
    );
    assert!(
        parsed["capacity"].get("bot_background").is_none(),
        "the retired Bot background limit is omitted: {parsed}"
    );
    assert!(
        parsed["capacity"]["conversation_background"]
            .get("limit")
            .is_none(),
        "the Computer owner has no per-conversation limit: {parsed}"
    );
    assert!(
        parsed["capacity"].get("user_shared_background").is_none(),
        "the Computer owner has no shared-member cap: {parsed}"
    );
    assert_eq!(
        parsed["capacity"]["computer_background"],
        json!({"running": 3, "limit": 20})
    );
    for leaked in [
        chat_a.to_string(),
        other_computer.to_string(),
        other_bot.to_string(),
        other_chat.to_string(),
        owner_key_a.clone(),
        other_key.clone(),
        "Other Bot Secret Name".to_owned(),
        "thread-a-secret-label".to_owned(),
        "cargo build thread-a-secret-command".to_owned(),
        "/secret/thread-a".to_owned(),
        "other-bot-secret-label-1".to_owned(),
        "other-bot-secret-command-1".to_owned(),
        "/secret/other-bot-1".to_owned(),
        "thread-a-running".to_owned(),
        "other-bot-running-1".to_owned(),
        "other-computer-secret-label".to_owned(),
        "other-computer-secret-command".to_owned(),
        "/secret/other-computer".to_owned(),
        "other-computer-running".to_owned(),
    ] {
        assert!(
            !listed.output.text.contains(&leaked),
            "the capacity listing leaks {leaked:?}: {}",
            listed.output.text
        );
    }

    // An older Computer omits `computer_background_limit`; the capacity
    // object then carries only the count for the whole Computer.
    let old = rt.run_process(None, neha_computer::ProcessCall::List).await;
    assert_eq!(
        old.status,
        neha_computer::ActionStatus::Succeeded,
        "{old:?}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&old.output.text).unwrap();
    assert_eq!(parsed["sessions"], json!([]));
    assert_eq!(
        parsed["capacity"]["computer_background"],
        json!({"running": 3})
    );
    assert_eq!(
        parsed["capacity"]["conversation_background"],
        json!({"running": 0})
    );
    assert!(
        parsed["capacity"]["computer_background"]
            .get("limit")
            .is_none()
    );

    // A background session listed for Thread B counts as its own occupancy,
    // and the durable row it now has also counts for the Bot and Computer.
    space
        .plane
        .store
        .processes()
        .insert_background_process(capacity_row(
            computer,
            bot,
            chat_b,
            owner,
            "thread-b-running",
            "thread-b work",
            "sleep 30",
            "/tmp/workspace",
            BackgroundProcessStatus::Running,
        ))
        .await
        .unwrap();
    let listed = rt.run_process(None, neha_computer::ProcessCall::List).await;
    assert_eq!(
        listed.status,
        neha_computer::ActionStatus::Succeeded,
        "{listed:?}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&listed.output.text).unwrap();
    assert_eq!(parsed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(
        parsed["capacity"]["conversation_background"],
        json!({"running": 1})
    );
    assert_eq!(
        parsed["capacity"]["computer_background"],
        json!({"running": 4, "limit": 20})
    );
    assert!(parsed["capacity"].get("bot_background").is_none());
    assert!(parsed["capacity"].get("user_shared_background").is_none());
    responder.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn process_list_omits_capacity_when_the_store_read_fails() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    rt.deps = Some(space.deps());

    let responder = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the process list frame arrives")
            .expect("the link stays open");
        let neha_computer::HostFrame::ProcessList { id, .. } = frame else {
            panic!("expected ProcessList, got {frame:?}");
        };
        let reply = neha_computer::ProcessListReply {
            sessions: Vec::new(),
            computer_background_limit: Some(20),
        };
        link.deliver(
            id,
            Answer::ActionResult {
                result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                    serde_json::to_string(&reply).unwrap(),
                )),
                picture: None,
                ui_preview: None,
            },
        );
    });

    let _refuse = neha_record_sql::store::refuse_next_background_computer_list_for_test(computer);
    let listed = rt.run_process(None, neha_computer::ProcessCall::List).await;
    responder.await.unwrap();
    assert_eq!(
        listed.status,
        neha_computer::ActionStatus::Succeeded,
        "{listed:?}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&listed.output.text).unwrap();
    assert_eq!(parsed["sessions"], json!([]));
    assert!(
        parsed.get("capacity").is_none(),
        "a failed capacity read must omit capacity instead of inventing zeroes: {}",
        listed.output.text
    );
}

/// A member who does not own a shared Computer is capped at eight running
/// background processes across all Conversations, while the Computer's owner
/// is not subject to that shared-member cap.
#[tokio::test(flavor = "multi_thread")]
async fn shared_computer_caps_a_non_owner_member_across_conversations() {
    use neha_record_sql::store::background::BackgroundProcessStatus;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let member = Id::new();
    let other_chat = Id::new();
    let third_chat = Id::new();
    let other_computer = Id::new();
    {
        let mut state = space.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().acting = member;
        for chat_id in [other_chat, third_chat] {
            state.chats.insert(
                chat_id,
                neha_record::state::ChatView {
                    id: chat_id,
                    owner,
                    bot,
                    status: neha_record::state::ChatStatus::Idle,
                    active_run: None,
                    plan: None,
                    waiting: None,
                    background: None,
                    last_message_preview: None,
                    work_plan: None,
                    work_plan_summary: None,
                },
            );
        }
    }

    for (index, (computer_id, chat_id, acting, status)) in [
        (
            computer,
            other_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            other_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            other_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            other_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            third_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            third_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            third_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            third_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
        // Another User's running process and an exited process of the member
        // do not count toward the member's running shared cap.
        (
            computer,
            other_chat,
            owner,
            BackgroundProcessStatus::Running,
        ),
        (
            computer,
            other_chat,
            member,
            BackgroundProcessStatus::Exited,
        ),
        // A running process on another Computer does not count either.
        (
            other_computer,
            other_chat,
            member,
            BackgroundProcessStatus::Running,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        space
            .plane
            .store
            .processes()
            .insert_background_process(capacity_row(
                computer_id,
                bot,
                chat_id,
                acting,
                &format!("shared-secret-session-{index}"),
                &format!("shared-secret-label-{index}"),
                &format!("shared-secret-command-{index}"),
                &format!("/secret/shared-{index}"),
                status,
            ))
            .await
            .unwrap();
    }

    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (member, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    rt.deps = Some(space.deps());

    let start = || neha_computer::ProcessCall::Start {
        command: "sleep 30".to_owned(),
        cwd: None,
        pty: false,
        wait_ms: 0,
        background: true,
        label: Some("shared-limit".to_owned()),
        notify_on_exit: true,
        watch_idle_secs: None,
        watch_max_secs: None,
    };
    let refused = rt.run_process(None, start()).await;
    assert_eq!(
        refused.status,
        neha_computer::ActionStatus::Failed,
        "{refused:?}"
    );
    assert_eq!(
        refused.error.as_deref(),
        Some(
            "You already have 8/8 running background processes on this shared Computer (none in this conversation, so process_stop here cannot free one). Starts are not queued. Do not sleep, poll, or bypass with '&'/'nohup'/'setsid'; call schedule_wake to retry later, or stop one of your processes in Activity -> Background processes."
        )
    );
    assert!(
        outgoing.try_recv().is_err(),
        "a refused shared start never reaches the Computer"
    );

    let responder = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the process list frame arrives")
            .expect("the link stays open");
        let neha_computer::HostFrame::ProcessList { id, .. } = frame else {
            panic!("expected ProcessList, got {frame:?}");
        };
        let reply = neha_computer::ProcessListReply {
            sessions: Vec::new(),
            computer_background_limit: Some(20),
        };
        link.deliver(
            id,
            Answer::ActionResult {
                result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                    serde_json::to_string(&reply).unwrap(),
                )),
                picture: None,
                ui_preview: None,
            },
        );
    });
    let listed = rt.run_process(None, neha_computer::ProcessCall::List).await;
    responder.await.unwrap();
    assert_eq!(
        listed.status,
        neha_computer::ActionStatus::Succeeded,
        "{listed:?}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&listed.output.text).unwrap();
    assert_eq!(parsed["sessions"], json!([]));
    assert_eq!(
        parsed["capacity"]["user_shared_background"],
        json!({"running": 8, "limit": 8})
    );
    assert_eq!(
        parsed["capacity"]["computer_background"],
        json!({"running": 9, "limit": 20})
    );
    assert_eq!(
        parsed["capacity"]["conversation_background"],
        json!({"running": 0})
    );
    assert!(parsed["capacity"].get("bot_background").is_none());
    assert!(
        parsed["capacity"]["conversation_background"]
            .get("limit")
            .is_none()
    );
    for leaked in [
        other_chat.to_string(),
        third_chat.to_string(),
        "shared-secret-session-0".to_owned(),
        "shared-secret-label-0".to_owned(),
        "shared-secret-command-0".to_owned(),
        "/secret/shared-0".to_owned(),
    ] {
        assert!(
            !listed.output.text.contains(&leaked),
            "the shared capacity listing leaks {leaked:?}: {}",
            listed.output.text
        );
    }

    // Two running processes in the member's current conversation: the refusal
    // names them as stoppable here.
    for index in 0..2 {
        space
            .plane
            .store
            .processes()
            .insert_background_process(capacity_row(
                computer,
                bot,
                chat,
                member,
                &format!("current-session-{index}"),
                "current-label",
                "sleep 30",
                "/tmp/workspace",
                BackgroundProcessStatus::Running,
            ))
            .await
            .unwrap();
    }
    let refused_here = rt.run_process(None, start()).await;
    assert_eq!(
        refused_here.status,
        neha_computer::ActionStatus::Failed,
        "{refused_here:?}"
    );
    assert_eq!(
        refused_here.error.as_deref(),
        Some(
            "You already have 8/8 running background processes on this shared Computer (2 in this conversation). Starts are not queued. Do not sleep or poll; stop one here with process_stop, or call schedule_wake to retry later."
        )
    );
}

/// A store read failure on the shared-member capacity check fails open: the
/// Computer's own machine-wide limit remains the hard cap, so a store hiccup
/// must not block a shared member from starting a process.
#[tokio::test(flavor = "multi_thread")]
async fn shared_user_capacity_read_failure_fails_open() {
    let (space, _owner, computer, bot, chat, run) = protocol_space().await;
    let member = Id::new();
    {
        let mut state = space.state.write().unwrap();
        state.runs.get_mut(&run).unwrap().acting = member;
    }
    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (member, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    rt.deps = Some(space.deps());

    let responder = tokio::spawn(async move {
        let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the process start frame arrives")
            .expect("the link stays open");
        let neha_computer::HostFrame::ProcessStart { id, .. } = frame else {
            panic!("expected ProcessStart, got {frame:?}");
        };
        let reply = neha_computer::ProcessReply {
            watch_id: None,
            session: "fail-open-bg".to_owned(),
            stdout: neha_computer::local::ProcessChunk::default(),
            stderr: neha_computer::local::ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
            conversation: None,
        };
        link.deliver(
            id,
            Answer::ActionResult {
                result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                    serde_json::to_string(&reply).unwrap(),
                )),
                picture: None,
                ui_preview: None,
            },
        );
    });

    let _refuse = neha_record_sql::store::refuse_next_background_computer_list_for_test(computer);
    let started = rt
        .run_process(
            None,
            neha_computer::ProcessCall::Start {
                command: "sleep 30".to_owned(),
                cwd: None,
                pty: false,
                wait_ms: 0,
                background: true,
                label: Some("fail-open".to_owned()),
                notify_on_exit: true,
                watch_idle_secs: None,
                watch_max_secs: None,
            },
        )
        .await;
    responder.await.unwrap();
    assert_eq!(
        started.status,
        neha_computer::ActionStatus::Succeeded,
        "a failed capacity read must not block the start: {started:?}"
    );
    let rows = space
        .plane
        .store
        .processes()
        .background_processes_for_computer(computer)
        .await
        .unwrap();
    assert!(
        rows.iter().any(|row| row.session_id == "fail-open-bg"),
        "the started background process is recorded"
    );
}

/// The Computer's owner may run more than eight background processes on their
/// own Computer, in one Conversation and across topics.
#[tokio::test(flavor = "multi_thread")]
async fn computer_owner_may_run_more_than_the_shared_member_cap() {
    use neha_record_sql::store::background::BackgroundProcessStatus;

    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let thread = Id::new();
    let groups = GroupLocks::default();
    let (inner, mut outgoing, link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let mut rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    rt.plane = Some(&space.plane);
    rt.deps = Some(space.deps());

    let responder = tokio::spawn(async move {
        for index in 0..10 {
            let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
                .await
                .expect("the process start frame arrives")
                .expect("the link stays open");
            let neha_computer::HostFrame::ProcessStart { id, .. } = frame else {
                panic!("expected ProcessStart, got {frame:?}");
            };
            let reply = neha_computer::ProcessReply {
                watch_id: None,
                session: format!("owner-bg-{index}"),
                stdout: neha_computer::local::ProcessChunk::default(),
                stderr: neha_computer::local::ProcessChunk::default(),
                exited: false,
                exit_code: None,
                signal: None,
                pty: false,
                screen: None,
                written: 0,
                note: None,
                conversation: None,
            };
            link.deliver(
                id,
                Answer::ActionResult {
                    result: neha_computer::ActionResult::succeeded(
                        neha_computer::ToolOutput::full(serde_json::to_string(&reply).unwrap()),
                    ),
                    picture: None,
                    ui_preview: None,
                },
            );
        }
        let frame = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
            .await
            .expect("the process list frame arrives")
            .expect("the link stays open");
        let neha_computer::HostFrame::ProcessList { id, .. } = frame else {
            panic!("expected ProcessList, got {frame:?}");
        };
        let reply = neha_computer::ProcessListReply {
            sessions: Vec::new(),
            computer_background_limit: Some(20),
        };
        link.deliver(
            id,
            Answer::ActionResult {
                result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
                    serde_json::to_string(&reply).unwrap(),
                )),
                picture: None,
                ui_preview: None,
            },
        );
    });

    for index in 0..10 {
        if index == 5 {
            space
                .state
                .write()
                .unwrap()
                .runs
                .get_mut(&run)
                .unwrap()
                .thread_id = Some(thread);
        }
        let started = rt
            .run_process(
                None,
                neha_computer::ProcessCall::Start {
                    command: "sleep 30".to_owned(),
                    cwd: None,
                    pty: false,
                    wait_ms: 0,
                    background: true,
                    label: Some(format!("owner-process-{index}")),
                    notify_on_exit: true,
                    watch_idle_secs: None,
                    watch_max_secs: None,
                },
            )
            .await;
        assert_eq!(
            started.status,
            neha_computer::ActionStatus::Succeeded,
            "owner start {index} is allowed: {started:?}"
        );
    }
    let rows = space
        .plane
        .store
        .processes()
        .background_processes_for_computer(computer)
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .filter(
                |row| row.status == BackgroundProcessStatus::Running && row.acting_user_id == owner
            )
            .count(),
        10,
        "all ten owner background processes are recorded as running"
    );

    let listed = rt.run_process(None, neha_computer::ProcessCall::List).await;
    responder.await.unwrap();
    assert_eq!(
        listed.status,
        neha_computer::ActionStatus::Succeeded,
        "{listed:?}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&listed.output.text).unwrap();
    assert_eq!(parsed["sessions"], json!([]));
    assert_eq!(
        parsed["capacity"]["computer_background"],
        json!({"running": 10, "limit": 20})
    );
    assert_eq!(
        parsed["capacity"]["conversation_background"],
        json!({"running": 0})
    );
    assert!(parsed["capacity"].get("bot_background").is_none());
    assert!(
        parsed["capacity"].get("user_shared_background").is_none(),
        "the Computer owner has no shared-member cap: {parsed}"
    );
}

#[tokio::test]
async fn shared_container_hides_the_owners_local_workspace_paths() {
    let (space, owner, computer, bot, chat, run) = protocol_space().await;
    let local_workspace = "/Users/ada/shared-local-root";
    {
        let mut state = space.plane.state.write().unwrap();
        let comp = state.computers.get_mut(&computer).unwrap();
        comp.kind = "local".to_owned();
        comp.owner = owner;
        comp.working_dir = local_workspace.to_owned();
    }
    let groups = GroupLocks::default();
    let (inner, _outgoing, _link) =
        remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
    let rt = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
    assert!(
        rt.hidden_workspace_prefixes(computer).is_empty(),
        "an owner acting in a private chat keeps the Local workspace paths"
    );

    let group = Id::new();
    space
        .record(
            Id::new(),
            "shared-container-group",
            vec![
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Shared"}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "member": {"kind": "bot", "id": bot},
                        "added_by": owner,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .chat = group;
    assert_eq!(
        rt.hidden_workspace_prefixes(computer),
        vec![local_workspace.to_owned()],
        "a shared container hides the owner's Local workspace paths"
    );
}
