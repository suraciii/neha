//! Usage ledger, Personal Provider isolation, and Space monthly Member quota
//! integration tests through the real service and a scripted Provider.

use std::sync::Arc;
use std::time::Duration;

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{AutomationOutcome, AutomationSkipReason, BotAccess, TaskState};
use neha::surface::{
    BotCreate, BotSharing, BotUpdate, CommandCall, GroupCreate, MemberQuotaMode, ModelDeclaration,
    ModelOverrides, ModelSet, ProviderAdd, ProviderEdit, ProviderProtocol, SpaceQuotaDefaultSet,
    SpaceQuotaMemberSet, UsagePeriod, UsageQueryScope, UsageSummaryRequest,
};
use neha::usage::{ModelPricing, ProviderScope};
use neha_space::test_support::expiry::{Clock as _, ManualClock};
use neha_space::test_support::server::start_with_clock;
use serde_json::{Value, json};

use super::*;

fn priced_provider_add(
    base_url: String,
    model: &str,
    personal: bool,
    pricing: ModelPricing,
) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        declarations: vec![ModelDeclaration {
            name: model.to_owned(),
            overrides: ModelOverrides {
                context_limit: Some(128_000),
                max_output: Some(4_096),
                reads_images: Some(false),
                tools: Some(true),
                thinking: None,
                pricing: Some(pricing),
                speech: None,
                enabled: None,
            },
        }],
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test-secret".to_owned(),
        default_model: (!personal).then(|| model.to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        personal,
    })
}

fn find_model_id(models: &Value, name: &str) -> Id {
    models
        .as_array()
        .expect("model list")
        .iter()
        .find(|item| item["name"] == json!(name))
        .and_then(|item| item["id"].as_str())
        .and_then(|id| id.parse().ok())
        .expect("expected model")
}

#[tokio::test(flavor = "multi_thread")]
async fn personal_provider_is_isolated_private_only_and_bypasses_space_quotas() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(dir.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut owner_ws, _owner_token) = admin(&running, &invite).await;

    let (space_url, space_task, _space_gates, _space_req) =
        gated_provider(vec![ScriptedReply::TextWithUsage {
            text: "space reply".to_owned(),
            prompt: 1_000,
            completion: 500,
        }])
        .await;
    let (personal_url, personal_task, _personal_gates, _personal_req) =
        gated_provider(vec![ScriptedReply::TextWithUsage {
            text: "personal reply".to_owned(),
            prompt: 2_000,
            completion: 1_000,
        }])
        .await;

    // Owner adds a priced Space Provider ($10/1M in, $20/1M out).
    let space_pricing = ModelPricing {
        input: 10_000_000,
        output: 20_000_000,
        ..ModelPricing::free()
    };
    let added_space = command(
        &mut owner_ws,
        Id::new(),
        priced_provider_add(space_url, "space-model", false, space_pricing),
    )
    .await;
    let space_model_id: Id =
        serde_json::from_value(added_space["models"][0]["id"].clone()).unwrap();

    // Join a Member.
    let (_member_id, member_token) = add_joined_member(&running, "Member").await;
    let mut member_ws = open_socket_with(&running, &member_token, &["model_pricing"]).await;

    // Owner sets the Space default monthly limit to $0 so Space Models are blocked for Members.
    command(
        &mut owner_ws,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;

    // Member adds a Personal Provider ($5/1M in, $15/1M out).
    let personal_pricing = ModelPricing {
        input: 5_000_000,
        output: 15_000_000,
        ..ModelPricing::free()
    };
    let added_personal = command(
        &mut member_ws,
        Id::new(),
        priced_provider_add(personal_url, "my-personal-model", true, personal_pricing),
    )
    .await;
    let personal_provider_id: Id =
        serde_json::from_value(added_personal["provider"].clone()).unwrap();
    let personal_model_id: Id =
        serde_json::from_value(added_personal["models"][0]["id"].clone()).unwrap();

    // Isolation: Owner CANNOT see Member's Personal Provider or Model.
    let owner_providers = command(&mut owner_ws, Id::new(), CommandCall::ProviderList).await;
    assert!(
        owner_providers
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["id"] != json!(personal_provider_id)),
        "Owner must never see another Member's Personal Provider: {owner_providers}"
    );
    let owner_models = command(&mut owner_ws, Id::new(), CommandCall::ModelList).await;
    assert!(
        owner_models
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["id"] != json!(personal_model_id)),
        "Owner must never see another Member's Personal Model: {owner_models}"
    );

    // Member sees both Space and Personal models with accurate scope tags.
    let member_models = command(&mut member_ws, Id::new(), CommandCall::ModelList).await;
    assert_eq!(
        find_model_id(&member_models, "my-personal-model"),
        personal_model_id
    );
    assert_eq!(find_model_id(&member_models, "space-model"), space_model_id);

    // Personal Model cannot become Space default.
    let (code, _) = try_command(
        &mut member_ws,
        Id::new(),
        CommandCall::ModelDefault {
            model: personal_model_id,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::Forbidden);

    // Member creates a private Bot using their Personal Model.
    let personal_bot = command(
        &mut member_ws,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Private Bot".to_owned(),
            model: Some(personal_model_id),
            computer: None,
            thinking: None,
            instructions: None,
            picture: None,
        }),
    )
    .await;
    let personal_bot_id: Id = serde_json::from_value(personal_bot["bot"]["id"].clone()).unwrap();
    let personal_chat_id: Id = serde_json::from_value(personal_bot["chat"]["id"].clone()).unwrap();

    // A claimant can work on a private Board; creating one that is already
    // shared with a Personal Model Bot is refused. A later Grant on the solo
    // Board is allowed and the shared container boundary refuses its Runs.
    let claimant_board = |public| CommandCall::BoardCreate {
        description: None,
        name: "Personal work".to_owned(),
        users: Vec::new(),
        bots: Vec::new(),
        claimants: vec![personal_bot_id],
        tags: Vec::new(),
        public,
    };
    assert_eq!(
        try_command(&mut member_ws, Id::new(), claimant_board(true))
            .await
            .unwrap_err()
            .0,
        ErrorCode::InvalidArgument
    );
    let private = command(&mut member_ws, Id::new(), claimant_board(false)).await;
    let board = serde_json::from_value(private["board"].clone()).unwrap();
    let share = CommandCall::BoardGrantSet {
        board,
        principal: neha::record::GroupPrincipal::Everyone,
        role: neha::record::GroupRole::Read,
    };
    let shared = command(&mut member_ws, Id::new(), share).await;
    assert_eq!(shared["board"], json!(board));
    command(
        &mut member_ws,
        Id::new(),
        CommandCall::BoardDelete { board },
    )
    .await;

    // Sharing the Bot itself is refused while it uses a Personal Model, but a
    // solo Group accepts it; the shared container boundary refuses its Runs.
    let (code, _) = try_command(
        &mut member_ws,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot: personal_bot_id,
            access: BotAccess::Everyone,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::InvalidArgument);

    let group = command(
        &mut member_ws,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            description: None,
            name: "Solo Group".to_owned(),
            users: Vec::new(),
            bots: vec![personal_bot_id],
            public: false,
        }),
    )
    .await;
    assert_eq!(group["created"], json!(true));

    // Running the Personal Model Bot SUCCEEDS even though Space quota is $0!
    let personal_run = run_of(&submit(&mut member_ws, personal_chat_id, "hi personal", None).await);
    assert_eq!(
        wait_run(&mut member_ws, personal_run).await["status"],
        "succeeded"
    );

    // Running a Space Model Bot FAILS because Space quota is $0!
    let space_bot = command(
        &mut member_ws,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Space Bot".to_owned(),
            model: Some(space_model_id),
            computer: None,
            thinking: None,
            instructions: None,
            picture: None,
        }),
    )
    .await;
    let space_chat_id: Id = serde_json::from_value(space_bot["chat"]["id"].clone()).unwrap();
    let blocked_run = run_of(&submit(&mut member_ws, space_chat_id, "hi space", None).await);
    assert_eq!(
        wait_run(&mut member_ws, blocked_run).await["status"],
        "failed"
    );

    // Member's own usage_summary(Me) shows the Personal call cost:
    // 2000 * $5/1M + 1000 * $15/1M = 10_000 + 15_000 = 25_000 micro-USD ($0.025).
    let my_summary = command(
        &mut member_ws,
        Id::new(),
        CommandCall::UsageSummary(UsageSummaryRequest {
            scope: UsageQueryScope::Me,
            period: UsagePeriod::Month,
            kind: neha::usage::UsageKindFilter::All,
            bot: None,
        }),
    )
    .await;
    assert_eq!(my_summary["total_cost_micro_usd"], json!(25_000));
    assert_eq!(my_summary["personal_cost_micro_usd"], json!(25_000));
    assert_eq!(my_summary["space_provided_cost_micro_usd"], json!(0));

    // Owner's Space usage_summary(Space) NEVER includes Member's Personal spend!
    let space_summary = command(
        &mut owner_ws,
        Id::new(),
        CommandCall::UsageSummary(UsageSummaryRequest {
            scope: UsageQueryScope::Space,
            period: UsagePeriod::Month,
            kind: neha::usage::UsageKindFilter::All,
            bot: None,
        }),
    )
    .await;
    assert_eq!(space_summary["total_cost_micro_usd"], json!(0));
    assert_eq!(space_summary["personal_cost_micro_usd"], json!(0));
    assert!(space_summary["by_model"].as_array().unwrap().is_empty());

    // Owner disabling allow_personal_providers prevents adding, updating,
    // refreshing, or editing Personal Providers while still allowing removal.
    command(
        &mut owner_ws,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(true),
            automations_paused: Some(false),
            allow_personal_providers: Some(false),
        },
    )
    .await;
    let (code, _) = try_command(
        &mut member_ws,
        Id::new(),
        priced_provider_add(
            "http://127.0.0.1:9/v1".to_owned(),
            "second-personal",
            true,
            ModelPricing::free(),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::Forbidden);
    for blocked_call in [
        CommandCall::ProviderEdit(ProviderEdit {
            provider: personal_provider_id,
            api_key: Some("sk-updated-secret".to_owned()),
            name: None,
            enabled: None,
            base_url: None,
            protocol: None,
            metadata_vendor: None,
            add_models: Vec::new(),
            remove_models: Vec::new(),
        }),
        CommandCall::ProviderRefresh {
            provider: personal_provider_id,
        },
        CommandCall::ModelSet(ModelSet {
            model: personal_model_id,
            overrides: ModelOverrides {
                max_output: Some(2_048),
                ..ModelOverrides::default()
            },
        }),
        CommandCall::ModelReset {
            model: personal_model_id,
            fields: Vec::new(),
        },
    ] {
        let (code, _) = try_command(&mut member_ws, Id::new(), blocked_call)
            .await
            .unwrap_err();
        assert_eq!(code, ErrorCode::Forbidden);
    }

    // Owner cannot remove Member's Personal Provider.
    let (code, _) = try_command(
        &mut owner_ws,
        Id::new(),
        CommandCall::ProviderRemove {
            provider: personal_provider_id,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(code, ErrorCode::Forbidden | ErrorCode::NotFound));

    // Member can still remove their own Personal Provider while disabled.
    command(
        &mut member_ws,
        Id::new(),
        CommandCall::ProviderRemove {
            provider: personal_provider_id,
        },
    )
    .await;

    let _ = member_ws.close(None).await;
    let _ = owner_ws.close(None).await;
    space_task.abort();
    personal_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn member_monthly_quota_enforces_mid_run_roles_and_utc_month_rollover() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(dir.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut owner_ws, _owner_token) = admin(&running, &invite).await;

    // Script: Step 1 calls a tool and spends $0.02 (1000 in @ $10/1M + 500 out @ $20/1M = $0.02);
    // Step 2 would succeed if allowed, but quota limit is $0.01 so step 2 is halted BEFORE calling the Model!
    // After advancing UTC month, Run 3 consumes reply 2 and succeeds!
    let (base_url, provider_task, _gates, recorded) = gated_provider(vec![
        ScriptedReply::ToolWithUsage {
            name: "shell".to_owned(),
            arguments: json!({"command": "printf ok"}),
            prompt: 1_000,
            completion: 500,
        },
        ScriptedReply::TextWithUsage {
            text: "next month reply".to_owned(),
            prompt: 100,
            completion: 50,
        },
    ])
    .await;

    let pricing = ModelPricing {
        input: 10_000_000,
        output: 20_000_000,
        ..ModelPricing::free()
    };
    let added = command(
        &mut owner_ws,
        Id::new(),
        priced_provider_add(base_url, "metered-model", false, pricing),
    )
    .await;
    let model_id: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();

    // Update pricing override via model_set to confirm pricing override works on wire.
    command(
        &mut owner_ws,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model: model_id,
            overrides: ModelOverrides {
                pricing: Some(ModelPricing {
                    input: 10_000_000,
                    output: 20_000_000,
                    ..ModelPricing::free()
                }),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;

    // Join an Admin and a Member.
    let (admin_id, admin_token) = add_joined_member(&running, "SpaceAdmin").await;
    let (member_id, member_token) = add_joined_member(&running, "Member").await;
    command(
        &mut owner_ws,
        Id::new(),
        CommandCall::UserSetRole {
            user: admin_id,
            role: neha::role::Role::Admin,
        },
    )
    .await;
    let mut admin_ws = open_socket_with(&running, &admin_token, &["model_pricing"]).await;
    let mut member_ws = open_socket_with(&running, &member_token, &["model_pricing"]).await;

    let users = command(&mut owner_ws, Id::new(), CommandCall::UserList).await;
    let owner_id: Id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["role"] == json!("owner"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Role boundaries:
    // 1. Member cannot view Space usage or quotas.
    assert_eq!(
        try_command(
            &mut member_ws,
            Id::new(),
            CommandCall::UsageSummary(UsageSummaryRequest {
                scope: UsageQueryScope::Space,
                period: UsagePeriod::Month,
                kind: neha::usage::UsageKindFilter::All,
                bot: None,
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    assert_eq!(
        try_command(&mut member_ws, Id::new(), CommandCall::SpaceQuotaGet)
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );
    // 2. Admin cannot set Space default monthly limit (Owner only) or edit Owner's limit.
    assert_eq!(
        try_command(
            &mut admin_ws,
            Id::new(),
            CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
                monthly_limit_micro_usd: Some(50_000),
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    assert_eq!(
        try_command(
            &mut admin_ws,
            Id::new(),
            CommandCall::SpaceQuotaMemberSet(SpaceQuotaMemberSet {
                user: owner_id,
                mode: MemberQuotaMode::Custom,
                monthly_limit_micro_usd: Some(10_000),
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    // 3. Admin CAN set Member's custom monthly limit to $0.01 (10_000 micro-USD).
    let quota_view = command(
        &mut admin_ws,
        Id::new(),
        CommandCall::SpaceQuotaMemberSet(SpaceQuotaMemberSet {
            user: member_id,
            mode: MemberQuotaMode::Custom,
            monthly_limit_micro_usd: Some(10_000),
        }),
    )
    .await;
    assert!(quota_view["members"].as_array().is_some());

    // Member creates a Bot with a hosted Computer so step 1 executes the shell tool.
    let (member_bot_id, chat_id, _computer_id) = hosted_bot(&mut member_ws).await;

    // Run 1: Step 1 executes ($0.02 spent > $0.01 limit), then Step 2 is halted BEFORE calling the provider!
    let run1 = run_of(&submit(&mut member_ws, chat_id, "do tool work", None).await);
    let finished1 = wait_run(&mut member_ws, run1).await;
    assert_eq!(finished1["status"], "failed");
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "step 2 must be blocked before calling the upstream provider"
    );

    // Space-wide usage must NOT expose another Member's private (owner_only) Bot name or ID,
    // and filtering Space usage by a private Bot ID must return NotFound.
    let space_usage = command(
        &mut owner_ws,
        Id::new(),
        CommandCall::UsageSummary(UsageSummaryRequest {
            scope: UsageQueryScope::Space,
            period: UsagePeriod::Month,
            kind: neha::usage::UsageKindFilter::All,
            bot: None,
        }),
    )
    .await;
    let by_bot = space_usage["by_bot"].as_array().unwrap();
    assert!(
        by_bot
            .iter()
            .all(|row| row["bot_id"].as_str() != Some(member_bot_id.to_string().as_str())),
        "Space usage must not disclose a Member's private Bot ID: {by_bot:?}"
    );
    assert_eq!(
        try_command(
            &mut owner_ws,
            Id::new(),
            CommandCall::UsageSummary(UsageSummaryRequest {
                scope: UsageQueryScope::Space,
                period: UsagePeriod::Month,
                kind: neha::usage::UsageKindFilter::All,
                bot: Some(member_bot_id),
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );

    // Sharing the Bot selectively with SpaceAdmin (excluding Owner) makes it visible to
    // SpaceAdmin in Space-wide usage while keeping it hidden from Owner, and preserves
    // caller-scoped BotUsage costs on the BotSharing and BotUpdate responses.
    let shared_resp = command(
        &mut member_ws,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: member_bot_id,
            access: neha::record::BotAccess::Named {
                users: vec![admin_id],
            },
        }),
    )
    .await;
    assert_eq!(shared_resp["usage"]["total_cost_micro_usd"], json!(20_000));
    let updated_resp = command(
        &mut member_ws,
        Id::new(),
        CommandCall::BotUpdate(
            serde_json::from_value::<BotUpdate>(json!({
                "bot": member_bot_id,
                "name": "Scout Renamed"
            }))
            .unwrap(),
        ),
    )
    .await;
    assert_eq!(updated_resp["usage"]["total_cost_micro_usd"], json!(20_000));
    let owner_selected_usage = command(
        &mut owner_ws,
        Id::new(),
        CommandCall::UsageSummary(UsageSummaryRequest {
            scope: UsageQueryScope::Space,
            period: UsagePeriod::Month,
            kind: neha::usage::UsageKindFilter::All,
            bot: None,
        }),
    )
    .await;
    assert!(
        owner_selected_usage["by_bot"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["bot_id"].as_str() != Some(member_bot_id.to_string().as_str())),
        "Space usage must not disclose a Selected Bot that excludes the calling Admin"
    );
    assert_eq!(
        try_command(
            &mut owner_ws,
            Id::new(),
            CommandCall::UsageSummary(UsageSummaryRequest {
                scope: UsageQueryScope::Space,
                period: UsagePeriod::Month,
                kind: neha::usage::UsageKindFilter::All,
                bot: Some(member_bot_id),
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    let admin_selected_usage = command(
        &mut admin_ws,
        Id::new(),
        CommandCall::UsageSummary(UsageSummaryRequest {
            scope: UsageQueryScope::Space,
            period: UsagePeriod::Month,
            kind: neha::usage::UsageKindFilter::All,
            bot: Some(member_bot_id),
        }),
    )
    .await;
    assert_eq!(
        admin_selected_usage["by_bot"][0]["bot_id"],
        json!(member_bot_id.to_string())
    );

    // Recorded cost ($0.02 = 20_000 micro-USD) appears on run_list and quota_status.
    let runs = command(
        &mut member_ws,
        Id::new(),
        CommandCall::RunList(neha::surface::RunList {
            bot: None,
            chat: Some(chat_id),
            thread: None,
            before_seq: None,
            limit: Some(10),
        }),
    )
    .await;
    assert_eq!(runs["runs"][0]["cost_micro_usd"], json!(20_000));
    assert_eq!(
        runs["runs"][0]["provider_scope"],
        json!(ProviderScope::Space)
    );

    let status = command(&mut member_ws, Id::new(), CommandCall::QuotaStatus).await;
    assert_eq!(status["member"]["spent_micro_usd"], json!(20_000));
    assert_eq!(status["member"]["limit_micro_usd"], json!(10_000));
    assert_eq!(status["member"]["exhausted"], json!(true));

    // Pre-flight refuses a second Run immediately in the same month without touching the provider.
    let run2 = run_of(&submit(&mut member_ws, chat_id, "blocked now", None).await);
    assert_eq!(wait_run(&mut member_ws, run2).await["status"], "failed");
    assert_eq!(recorded.lock().unwrap().len(), 1);

    // Advance UTC clock into the next calendar month (+35 days): quota resets to $0 and Run 3 succeeds!
    clock.advance(Duration::from_secs(35 * 24 * 60 * 60));
    let status_after = command(&mut member_ws, Id::new(), CommandCall::QuotaStatus).await;
    assert_eq!(status_after["member"]["spent_micro_usd"], json!(0));
    assert_eq!(status_after["member"]["exhausted"], json!(false));

    let run3 = run_of(&submit(&mut member_ws, chat_id, "next month works", None).await);
    assert_eq!(wait_run(&mut member_ws, run3).await["status"], "succeeded");
    assert_eq!(recorded.lock().unwrap().len(), 2);

    let _ = member_ws.close(None).await;
    let _ = admin_ws.close(None).await;
    let _ = owner_ws.close(None).await;
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unpriced_space_model_blocked_under_finite_limit_and_board_task_does_not_retry() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(dir.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut owner_ws, _owner_token) = admin(&running, &invite).await;

    let (base_url, provider_task, _gates, recorded) = gated_provider(vec![
        ScriptedReply::TextWithUsage {
            text: "unlimited works".to_owned(),
            prompt: 200,
            completion: 100,
        },
        ScriptedReply::TextWithUsage {
            text: "free works".to_owned(),
            prompt: 200,
            completion: 100,
        },
    ])
    .await;

    // Owner connects an UNPRICED runnable Space Model plus an unpriced non-tool model.
    let added = command(
        &mut owner_ws,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: vec![
                ModelDeclaration {
                    name: "unpriced-runnable".to_owned(),
                    overrides: ModelOverrides {
                        context_limit: Some(128_000),
                        max_output: Some(4_096),
                        reads_images: Some(false),
                        tools: Some(true),
                        thinking: None,
                        pricing: None,
                        speech: None,
                        enabled: None,
                    },
                },
                ModelDeclaration {
                    name: "unpriced-no-tools".to_owned(),
                    overrides: ModelOverrides {
                        context_limit: Some(128_000),
                        max_output: Some(4_096),
                        reads_images: Some(false),
                        tools: Some(false),
                        thinking: None,
                        pricing: None,
                        speech: None,
                        enabled: None,
                    },
                },
            ],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url,
            api_key: "sk-test-secret".to_owned(),
            default_model: Some("unpriced-runnable".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let model_id = find_model_id(&added["models"], "unpriced-runnable");

    // Space quota view warns ONLY about runnable unpriced models (tools == true).
    let quota_view = command(&mut owner_ws, Id::new(), CommandCall::SpaceQuotaGet).await;
    let hints = quota_view["unpriced_space_models"].as_array().unwrap();
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0]["model_name"], json!("unpriced-runnable"));

    let (_member_id, member_token) = add_joined_member(&running, "Member").await;
    let mut member_ws = open_socket_with(&running, &member_token, &["model_pricing"]).await;
    let (member_bot_id, chat_id, _computer) = hosted_bot(&mut member_ws).await;

    // 1. Default limit is unlimited -> unpriced Space Model runs normally.
    let run1 = run_of(&submit(&mut member_ws, chat_id, "hi unlimited", None).await);
    assert_eq!(wait_run(&mut member_ws, run1).await["status"], "succeeded");
    assert_eq!(recorded.lock().unwrap().len(), 1);

    // 2. Owner enforces a finite $20/month default limit -> unpriced Space Model is blocked!
    command(
        &mut owner_ws,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(20_000_000),
        }),
    )
    .await;
    let run2 = run_of(&submit(&mut member_ws, chat_id, "blocked unpriced", None).await);
    let finished2 = wait_run(&mut member_ws, run2).await;
    assert_eq!(finished2["status"], "failed");
    let err2 = finished2["error"].as_str().unwrap_or_default();
    assert!(
        err2.contains("unpriced-runnable") && err2.contains("Free ($0)"),
        "expected UnpricedModelBlocked detail, got: {err2}"
    );
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "provider must not be called when unpriced Space Model is blocked"
    );

    // 3. Board Task fails without auto-retrying when blocked by UnpricedModelBlocked.
    let group = command(
        &mut member_ws,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            description: None,
            name: "Board Group".to_owned(),
            users: Vec::new(),
            bots: vec![member_bot_id],
            public: false,
        }),
    )
    .await;
    let group_id: Id = serde_json::from_value(group["group"].clone()).unwrap();
    let board = command(
        &mut member_ws,
        Id::new(),
        CommandCall::BoardCreate {
            description: None,
            name: "Work".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
            claimants: vec![member_bot_id],
            tags: Vec::new(),
        },
    )
    .await;
    let board_id: Id = serde_json::from_value(board["board"].clone()).unwrap();
    crate::legacy_attachment(&running, group_id, board_id).await;
    let created_task = command(
        &mut member_ws,
        Id::new(),
        CommandCall::TaskCreate {
            group: group_id,
            title: None,
            text: "Blocked task".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task_id: Id = serde_json::from_value(created_task["task"].clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let failed = running
                .test_fields()
                .store
                .reader()
                .task_by_id(task_id)
                .await
                .unwrap()
                .is_some_and(|task| task.state == TaskState::Failed);
            if failed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Board Task transitions to Failed");
    // Confirm the Board Task did not auto-retry (only 1 run created for it and 0 new provider hits).
    let events = running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    let board_runs = events
        .iter()
        .filter(|event| {
            event.kind == neha::record::EventKind::RunQueued
                && event.data["origin"] == json!("board_task")
        })
        .count();
    assert_eq!(
        board_runs, 1,
        "Board Task must not auto-retry on quota refusal"
    );
    assert_eq!(recorded.lock().unwrap().len(), 1);

    // 4. Owner marks the Model explicitly Free ($0) -> Member's Chat Run succeeds!
    command(
        &mut owner_ws,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model: model_id,
            overrides: ModelOverrides {
                pricing: Some(ModelPricing::free()),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;
    let run3 = run_of(&submit(&mut member_ws, chat_id, "hi free", None).await);
    assert_eq!(wait_run(&mut member_ws, run3).await["status"], "succeeded");
    assert_eq!(recorded.lock().unwrap().len(), 2);

    let _ = member_ws.close(None).await;
    let _ = owner_ws.close(None).await;
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn automation_quota_refusal_detail_and_quiet_watcher_exemption() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(dir.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut local, recorded, _gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            ScriptedReply::Tool {
                name: "automation_create".to_owned(),
                arguments: json!({
                    "name": "scheduled report",
                    "when": {"kind": "schedule", "every_seconds": 300},
                    "prompt": "Generate report"
                }),
            },
            ScriptedReply::Text("scheduled created".to_owned()),
            ScriptedReply::Tool {
                name: "automation_create".to_owned(),
                arguments: json!({
                    "name": "file watcher",
                    "when": {"kind": "watch", "command": "cat status.txt", "every_seconds": 300},
                    "prompt": "Report change"
                }),
            },
            ScriptedReply::Text("watcher created".to_owned()),
        ],
    )
    .await;

    // Set pricing on the default Space Model so the refusal is MemberLimitExceeded (not Unpriced).
    let models = command(&mut local.socket, Id::new(), CommandCall::ModelList).await;
    let model_id: Id = serde_json::from_value(models[0]["id"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model: model_id,
            overrides: ModelOverrides {
                pricing: Some(ModelPricing {
                    input: 1_000_000,
                    output: 2_000_000,
                    ..ModelPricing::free()
                }),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;

    // Create both a Schedule Automation and a Watcher Automation while quota is unlimited.
    let run_s = run_of(&submit(&mut local.socket, local.chat, "add schedule", None).await);
    assert_eq!(
        wait_run(&mut local.socket, run_s).await["status"],
        "succeeded"
    );
    let run_w = run_of(&submit(&mut local.socket, local.chat, "add watcher", None).await);
    assert_eq!(
        wait_run(&mut local.socket, run_w).await["status"],
        "succeeded"
    );
    let requests_before = recorded.lock().unwrap().len();

    let mut automation_ws = open_socket_with(&running, &local.token, &[]).await;
    let works = command(
        &mut automation_ws,
        Id::new(),
        CommandCall::AutomationList {
            bot: Some(local.bot),
        },
    )
    .await;
    let sched_work: Id = serde_json::from_value(
        works
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == json!("scheduled report"))
            .unwrap()["work"]
            .clone(),
    )
    .unwrap();
    let watch_work: Id = serde_json::from_value(
        works
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == json!("file watcher"))
            .unwrap()["work"]
            .clone(),
    )
    .unwrap();

    // Exhaust Member quota by setting Space default monthly limit to $0.00.
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
            monthly_limit_micro_usd: Some(0),
        }),
    )
    .await;

    // 1. Trigger Scheduled Automation -> skipped with QuotaExceeded AND structured detail
    //    naming both the triggered limit ($0.00) and the UTC reset date!
    let expected_reset = clock.now().utc_next_month_start().date();
    let sched_res = command(
        &mut automation_ws,
        Id::new(),
        CommandCall::AutomationRun { work: sched_work },
    )
    .await;
    let sched_outcome: AutomationOutcome =
        serde_json::from_value(sched_res["outcome"].clone()).unwrap();
    match sched_outcome {
        AutomationOutcome::Skipped {
            reason: AutomationSkipReason::QuotaExceeded,
            detail: Some(detail),
        } => {
            assert!(
                detail.contains("$0.00") && detail.contains(&expected_reset),
                "expected limit and UTC reset date in detail, got: {detail}"
            );
        }
        other => panic!("expected QuotaExceeded skip with detail, got {other:?}"),
    }

    // 2. Quiet Watcher check #1 (baseline) MUST still execute its shell command even
    //    while quota is exhausted, and record Checked (0 model calls)!
    let watch_run1 = command(
        &mut automation_ws,
        Id::new(),
        CommandCall::AutomationRun { work: watch_work },
    )
    .await;
    assert_eq!(watch_run1["status"], json!("checking"));
    let check1: Id = serde_json::from_value(watch_run1["run"].clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let approval = running
                .test_fields()
                .store
                .reader()
                .approvals_for_run(check1)
                .await
                .unwrap()
                .into_iter()
                .find(|a| a.run == check1)
                .map(|a| a.approval);
            if let Some(approval) = approval {
                decide_approval(&mut local.socket, approval, true, false).await;
                break;
            }
            if running
                .test_fields()
                .state
                .read()
                .unwrap()
                .runs
                .get(&check1)
                .is_some_and(|r| !r.actions.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("check1 approval or action");
    tokio::time::timeout(
        Duration::from_secs(10),
        automation::answer_shell(&mut local.device, 0, "v1", ""),
    )
    .await
    .expect("quiet check1 reaches computer");
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let history = command(
                &mut automation_ws,
                Id::new(),
                CommandCall::AutomationHistory {
                    work: watch_work,
                    limit: Some(20),
                },
            )
            .await;
            if !history.as_array().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("baseline firing recorded");
    let baseline_history = command(
        &mut automation_ws,
        Id::new(),
        CommandCall::AutomationHistory {
            work: watch_work,
            limit: Some(20),
        },
    )
    .await;
    assert_eq!(baseline_history[0]["outcome"]["kind"], "checked");

    // 3. Quiet Watcher check #2 sees CHANGED output ("v2") -> NOW complete_check enforces
    //    quota before starting a Model Run and skips with QuotaExceeded + detail!
    clock.advance(Duration::from_secs(60));
    let watch_run2 = command(
        &mut automation_ws,
        Id::new(),
        CommandCall::AutomationRun { work: watch_work },
    )
    .await;
    assert_eq!(watch_run2["status"], json!("checking"));
    let check2: Id = serde_json::from_value(watch_run2["run"].clone()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let approval = running
                .test_fields()
                .store
                .reader()
                .approvals_for_run(check2)
                .await
                .unwrap()
                .into_iter()
                .find(|a| a.run == check2)
                .map(|a| a.approval);
            if let Some(approval) = approval {
                decide_approval(&mut local.socket, approval, true, false).await;
                break;
            }
            if running
                .test_fields()
                .state
                .read()
                .unwrap()
                .runs
                .get(&check2)
                .is_some_and(|r| !r.actions.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("check2 approval or action");
    tokio::time::timeout(
        Duration::from_secs(10),
        automation::answer_shell(&mut local.device, 0, "v2", ""),
    )
    .await
    .expect("quiet check2 reaches computer");
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let mut replayed = neha_record::state::ReplayState::default();
            running
                .test_fields()
                .store
                .replay(&mut replayed)
                .await
                .unwrap();
            if replayed
                .cold()
                .automation_firing_history(&watch_work)
                .is_some_and(|h| h.len() == 2)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("changed firing recorded");
    let mut replayed = neha_record::state::ReplayState::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    let latest = replayed.automation_history(watch_work, 20)[0]
        .outcome
        .clone();
    match latest {
        AutomationOutcome::Skipped {
            reason: AutomationSkipReason::QuotaExceeded,
            detail: Some(detail),
        } => {
            assert!(
                detail.contains("$0.00") && detail.contains(&expected_reset),
                "expected limit and UTC reset date on changed Watcher skip, got: {detail}"
            );
        }
        other => panic!("expected QuotaExceeded skip on changed Watcher, got {other:?}"),
    }
    assert_eq!(
        recorded.lock().unwrap().len(),
        requests_before,
        "quiet Watcher checks and quota-skipped handoff must make zero Model calls"
    );

    let _ = automation_ws.close(None).await;
    let _ = local.device.close(None).await;
    let _ = local.socket.close(None).await;
    local.provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_usage_attributes_computers_to_their_owner() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(dir.path()), 0, clock.clone())
        .await
        .unwrap();
    let (mut owner_ws, _owner_token) = admin(&running, "").await;
    let users = command(&mut owner_ws, Id::new(), CommandCall::UserList).await;
    let owner_id: Id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["role"] == json!("owner"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Two live computers: one billed to its Owner, one whose recorded owner is
    // no longer a User (a departed member's Computer keeps its ledger rows).
    let mine = command(
        &mut owner_ws,
        Id::new(),
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Mine".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let mine: Id = serde_json::from_value(mine["id"].clone()).unwrap();
    let theirs = command(
        &mut owner_ws,
        Id::new(),
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Theirs".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let theirs: Id = serde_json::from_value(theirs["id"].clone()).unwrap();

    let server = neha_space::test_support::server::server_for_test(&running);
    let ledger = neha_space::test_support::server::store(server);
    let now = clock.now();
    for (computer_id, computer_name, owner_user_id) in [
        (mine, "Mine", Some(owner_id)),
        (theirs, "Theirs", Some(Id::new())),
    ] {
        ledger
            .record_compute_usage(neha_record::billing::ComputeUsageRecordRow {
                id: Id::new(),
                idempotency_key: format!("compute:test:{computer_id}"),
                created_at: now.as_microseconds(),
                month_key: now.utc_month_key(),
                day_key: now.date(),
                owner_user_id: owner_user_id.unwrap(),
                computer_id,
                computer_name: computer_name.to_owned(),
                is_default: false,
                session_id: format!("session-{computer_id}"),
                slice_index: 0,
                duration_seconds: 60,
                billing_scope: neha_record::billing::ComputeBillingScope::Space,
                rate_micro_usd_per_hour: 60_000,
                cost_micro_usd: 1_000,
                deployment_synced: true,
            })
            .await
            .unwrap();
    }

    let usage = command(
        &mut owner_ws,
        Id::new(),
        CommandCall::UsageSummary(UsageSummaryRequest {
            scope: UsageQueryScope::Space,
            period: UsagePeriod::Month,
            kind: neha::usage::UsageKindFilter::All,
            bot: None,
        }),
    )
    .await;
    let rows = usage["by_computer"].as_array().expect("by_computer rows");
    let mine_row = rows
        .iter()
        .find(|row| row["computer_id"] == json!(mine))
        .expect("the owner's Computer row");
    assert_eq!(mine_row["owner_user_id"], json!(owner_id));
    assert_eq!(mine_row["owner_name"], json!("Ada"));
    let theirs_row = rows
        .iter()
        .find(|row| row["computer_id"] == json!(theirs))
        .expect("the departed owner's Computer row");
    assert!(
        theirs_row.get("owner_user_id").is_none(),
        "a removed owner is omitted rather than shown as a stale name"
    );
    assert!(theirs_row.get("owner_name").is_none());

    // The departed owner's history stays in the report, but the editable
    // quota roster lists current Members only.
    let quota = command(&mut owner_ws, Id::new(), CommandCall::SpaceQuotaGet).await;
    assert_eq!(quota["members"].as_array().unwrap().len(), 1, "{quota}");
    assert_eq!(quota["members"][0]["user_id"], json!(owner_id));

    running.shutdown().await;
}
