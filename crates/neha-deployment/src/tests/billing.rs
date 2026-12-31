//! Control Plane Deployment hosted Providers, published Models, Space credit
//! balances, anti-abuse one-time Account initial credit, and delegated metering.

use neha::usage::{ComputePolicy, ModelPricing, ProviderScope, Usage};

use neha_space::server::{ComputeUsageDebit, DelegatedModels, DeploymentUsageDebit};

use super::*;

#[tokio::test]
async fn deployment_providers_account_credits_metering_and_initial_credit_anti_abuse() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (member, member_cookie) = fixture.account_cookie("builder@example.com", 4).await;

    // 1. Non-Operator cannot access Operator billing endpoints.
    for path in [
        "/api/host/admin/providers",
        "/api/host/admin/models",
        "/api/host/admin/credits",
        "/api/host/admin/usage",
    ] {
        let resp = fixture.get(path, DOMAIN, Some(&member_cookie)).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{path}");
    }

    // 2. Operator cannot publish an unpriced Deployment Model.
    let unpriced = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Bad Hosted",
                "protocol": "chat_completions",
                "base_url": "https://api.example.com/v1",
                "api_key": "sk-operator-secret",
                "models": [
                    { "name": "no-price-model", "published": true }
                ]
            }),
        )
        .await;
    assert_eq!(unpriced.status(), StatusCode::BAD_REQUEST);

    // 3. Operator adds a Deployment Provider with one priced published Model and one $0 free Model.
    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Hosted OpenAI",
                "protocol": "chat_completions",
                "base_url": "https://api.openai.com/v1",
                "api_key": "sk-operator-secret-key",
                "models": [
                    {
                        "name": "hosted-pro",
                        "display_name": "Hosted Pro",
                        "context_limit": 128000,
                        "max_output": 8192,
                        "tools": true,
                        "pricing": {
                            "input": 2000000,
                            "output": 8000000
                        },
                        "published": true
                    },
                    {
                        "name": "hosted-free",
                        "tools": true,
                        "pricing": {
                            "input": 0,
                            "output": 0
                        },
                        "published": true
                    }
                ]
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let added_json: Value = added.json().await.expect("provider response");
    let provider_id: Id = added_json["provider"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let models = added_json["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    let pro_model_id: Id = models.iter().find(|m| m["name"] == "hosted-pro").unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let free_model_id: Id = models.iter().find(|m| m["name"] == "hosted-free").unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    // First published tool-capable Model became the Deployment recommended default.
    assert_eq!(
        models.iter().find(|m| m["name"] == "hosted-pro").unwrap()["is_default"],
        json!(true)
    );
    // API key is never returned in admin list responses.
    let listed_providers = fixture
        .get("/api/host/admin/providers", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(
        !listed_providers
            .to_string()
            .contains("sk-operator-secret-key")
    );

    // 4. Operator sets one-time Account initial credit to $5.00 (5_000_000 micro-USD).
    let cfg = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "default_initial_credit_micro_usd": 5_000_000 }),
        )
        .await;
    assert_eq!(cfg.status(), StatusCode::OK);

    // 5. Member creates Space A -> Account receives $5.00 initial credit automatically.
    let space_a = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "Alpha" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_a_id: Id = space_a["space"]["id"].as_str().unwrap().parse().unwrap();
    let detail_a = fixture
        .get(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(detail_a["account"]["granted_micro_usd"], json!(5_000_000));
    assert_eq!(detail_a["account"]["remaining_micro_usd"], json!(5_000_000));
    assert_eq!(detail_a["grants"].as_array().unwrap().len(), 1);

    // 6. Account-bound credit survives deleting Space A and does NOT re-grant initial credit on Space B.
    let deleted = fixture
        .post(
            &format!("/api/host/spaces/{space_a_id}/delete"),
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "Alpha" }),
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

    let space_b = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "Beta" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_b_id: Id = space_b["space"]["id"].as_str().unwrap().parse().unwrap();
    let detail_b = fixture
        .get(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(detail_b["account"]["granted_micro_usd"], json!(5_000_000));
    assert_eq!(detail_b["account"]["remaining_micro_usd"], json!(5_000_000));
    assert_eq!(detail_b["grants"].as_array().unwrap().len(), 1);

    // Credits overview tracks active remaining exposure on Accounts (no deleted-Space frozen balance).
    let overview = fixture
        .get("/api/host/admin/credits", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        overview["active_remaining_exposure_micro_usd"],
        json!(5_000_000)
    );

    // 7. Operator grants $100.00 to the Account with an audit note and verifies revoke guard.
    let grant = fixture
        .post(
            &format!("/api/host/admin/credits/{}/grant", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "amount_usd": "100", "note": "Team Q1 allowance" }),
        )
        .await;
    assert_eq!(grant.status(), StatusCode::OK);
    let over_revoke = fixture
        .post(
            &format!("/api/host/admin/credits/{}/revoke", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "amount_usd": "150", "note": "too much" }),
        )
        .await;
    assert_eq!(over_revoke.status(), StatusCode::BAD_REQUEST);

    // 8. Space B sees the Deployment hosted Model with scope=deployment,
    //    and its sealed API key lives strictly in Control Plane (never Space secrets).
    let server = fixture
        ._running
        .space_server_for_test(space_b_id)
        .await
        .expect("Space B is open");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("local Owner");
    let listed_models = execute_test_command(&server, &owner_local, CommandCall::ModelList)
        .await
        .expect("model_list");
    let pro_entry = listed_models
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(pro_model_id))
        .expect("Deployment hosted model visible in Space");
    assert_eq!(pro_entry["scope"], json!(ProviderScope::Deployment));
    assert_eq!(pro_entry["is_default"], json!(true));
    assert!(
        neha_space::server::test_support::secrets_for_test(&server)
            .provider_key(provider_id)
            .await
            .is_err(),
        "Deployment Provider key must NEVER be stored in Space secrets"
    );

    // Primary Bot auto-provisions out of the box when the Space is funded!
    let primary =
        neha_space::server::test_support::ensure_primary_bot_for_test(&server, &owner_local)
            .await
            .expect("ensure_primary_bot");
    assert!(
        primary.is_some(),
        "funded Space with Deployment default model should create Neha primary Bot"
    );

    // Delegated runtime resolves the sealed key transiently in memory.
    let hosting = Arc::clone(&fixture._running.hosting);
    let runtime = hosting
        .resolve_runtime(space_b_id, pro_model_id)
        .await
        .expect("resolve_runtime")
        .expect("published model resolves");
    assert_eq!(runtime.api_key, "sk-operator-secret-key");
    assert_eq!(
        runtime.model.pricing,
        Some(ModelPricing {
            input: 2_000_000,
            output: 8_000_000,
            cache_read: None,
            cache_write: None,
            reasoning: None,
            context_over_200k: None,
            audio_input_per_minute: None,
            tts_per_million_chars: None,

            web_search_per_1k: None,
            realtime: None,
        })
    );

    // 9. Idempotent debit metering: sending the same idempotency_key twice only debits once!
    let owner_subject = server
        .identity
        .delegated_subject(owner_local.id)
        .await
        .unwrap();
    let now = neha::time::Timestamp::now();
    let debit = DeploymentUsageDebit {
        idempotency_key: format!("{space_b_id}:{}:chat:1", Id::new()),
        space_id: space_b_id,
        subject: owner_subject.clone(),
        provider_id,
        model_id: Some(pro_model_id),
        model_name: "hosted-pro".to_owned(),
        usage: Usage {
            uncached_input: 500_000,
            output: 250_000,
            ..Usage::default()
        },
        cost_micro_usd: 3_000_000, // $3.00
        cache_savings_micro_usd: 0,
        created_at: now.as_microseconds(),
        month_key: now.utc_month_key(),
        day_key: now.date(),
    };
    hosting
        .record_debit(debit.clone())
        .await
        .expect("first debit");
    hosting
        .record_debit(debit)
        .await
        .expect("idempotent duplicate debit");

    let quota_status = execute_test_command(&server, &owner_local, CommandCall::QuotaStatus)
        .await
        .expect("quota_status");
    assert_eq!(
        quota_status["deployment_credit"]["granted_micro_usd"],
        json!(105_000_000)
    );
    assert_eq!(
        quota_status["deployment_credit"]["spent_micro_usd"],
        json!(3_000_000)
    );
    assert_eq!(
        quota_status["deployment_credit"]["remaining_micro_usd"],
        json!(102_000_000)
    );

    // Self-service `/api/host/billing` returns the Account's balance, ledger, and cross-Space usage.
    let self_billing = fixture
        .get("/api/host/billing?period=30d", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        self_billing["credit"]["granted_micro_usd"],
        json!(105_000_000)
    );
    assert_eq!(
        self_billing["credit"]["remaining_micro_usd"],
        json!(102_000_000)
    );
    assert_eq!(self_billing["grants"].as_array().unwrap().len(), 2);
    assert_eq!(
        self_billing["usage"]["total_cost_micro_usd"],
        json!(3_000_000)
    );

    // Admin usage analytics reports the $3.00 spend, $102.00 remaining exposure, and by_account row.
    let admin_usage = fixture
        .get(
            "/api/host/admin/usage?period=month",
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(admin_usage["total_cost_micro_usd"], json!(3_000_000));
    assert_eq!(
        admin_usage["active_remaining_exposure_micro_usd"],
        json!(102_000_000)
    );
    assert_eq!(admin_usage["calls"], json!(1));
    assert_eq!(admin_usage["by_account"][0]["account_id"], json!(member.id));

    // 10. Global pause kill switch & Account suspend both refuse Deployment Model pre-flight checks.
    let paused = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "managed_models_paused": true }),
        )
        .await;
    assert_eq!(paused.status(), StatusCode::OK);
    let record = server.store.record();
    let delegated_ref: Arc<dyn DelegatedModels> = Arc::clone(&hosting) as Arc<dyn DelegatedModels>;
    let check =
        neha_record::billing::check_quota_allowed(neha_record::billing::QuotaCheckContext {
            store: record.as_ref(),
            delegated_models: Some(&delegated_ref),
            space_id: Some(space_b_id),
            subject_resolver: Some(&server.identity),
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: owner_local.id,
            skip_when_low_budget: false,
            now: neha::time::Timestamp::now(),
        })
        .await;
    assert!(check.is_err(), "global pause must block Deployment calls");

    // Unpause, then suspend the Account specifically -> still refused.
    fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "managed_models_paused": false }),
        )
        .await;
    let suspended = fixture
        .patch(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "suspended": true }),
        )
        .await;
    assert_eq!(suspended.status(), StatusCode::OK);
    let check =
        neha_record::billing::check_quota_allowed(neha_record::billing::QuotaCheckContext {
            store: record.as_ref(),
            delegated_models: Some(&delegated_ref),
            space_id: Some(space_b_id),
            subject_resolver: Some(&server.identity),
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: owner_local.id,
            skip_when_low_budget: false,
            now: neha::time::Timestamp::now(),
        })
        .await;
    assert!(
        check.is_err(),
        "Account suspend must block Deployment calls"
    );

    // Resume Account -> allowed again!
    fixture
        .patch(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "suspended": false }),
        )
        .await;
    let check =
        neha_record::billing::check_quota_allowed(neha_record::billing::QuotaCheckContext {
            store: record.as_ref(),
            delegated_models: Some(&delegated_ref),
            space_id: Some(space_b_id),
            subject_resolver: Some(&server.identity),
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: owner_local.id,
            skip_when_low_budget: false,
            now: neha::time::Timestamp::now(),
        })
        .await;
    assert!(check.is_ok(), "resumed funded Account must be allowed");

    // 11. When a published Free tool-capable Model exists, an unfunded (`$0`) Account falls back
    //     to that Free Model (`funded = true, ever_funded = false`). When only priced Models are
    //     published, the unfunded Account reports `funded = false, ever_funded = false`, whereas a
    //     funded Account reports `funded = true, ever_funded = true` and a suspended funded
    //     Account reports `funded = false, ever_funded = true` so preflight still resolves
    //     Deployment scope and returns the actionable quota refusal instead of "no default Model".
    let funded_catalog = hosting
        .catalog(space_b_id, owner_subject.clone())
        .await
        .expect("funded catalog");
    assert!(funded_catalog.funded);
    assert!(funded_catalog.ever_funded);
    assert_eq!(funded_catalog.default_model_id, Some(pro_model_id));
    let unfunded_space_id = Id::new();
    let unfunded_with_free = hosting
        .catalog(unfunded_space_id, None)
        .await
        .expect("unfunded catalog with free model");
    assert!(
        unfunded_with_free.funded && !unfunded_with_free.ever_funded,
        "Account with $0 credit must fall back to the published Free tool Model"
    );
    assert_eq!(unfunded_with_free.default_model_id, Some(free_model_id));
    fixture
        .patch(
            &format!("/api/host/admin/models/{free_model_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "published": false }),
        )
        .await;
    let unfunded_paid_only = hosting
        .catalog(unfunded_space_id, None)
        .await
        .expect("unfunded paid-only catalog");
    assert!(
        !unfunded_paid_only.funded && !unfunded_paid_only.ever_funded,
        "Account with $0 credit and no published Free Model must be neither funded nor ever_funded"
    );
    fixture
        .patch(
            &format!("/api/host/admin/models/{free_model_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "published": true }),
        )
        .await;
    fixture
        .patch(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "suspended": true }),
        )
        .await;
    let suspended_catalog = hosting
        .catalog(space_b_id, owner_subject.clone())
        .await
        .expect("suspended catalog");
    assert!(
        !suspended_catalog.funded && suspended_catalog.ever_funded,
        "suspended hosted Account must keep ever_funded = true for Deployment quota preflight"
    );
    fixture
        .patch(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "suspended": false }),
        )
        .await;

    // 12. Setting `tools = false` on the active Deployment default Model is refused
    //     BEFORE persisting any concurrent changes to the DB.
    let bad_patch = fixture
        .patch(
            &format!("/api/host/admin/models/{pro_model_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({
                "tools": false,
                "pricing": { "input": 99_000_000, "output": 99_000_000 }
            }),
        )
        .await;
    assert_eq!(bad_patch.status(), StatusCode::BAD_REQUEST);
    let models_after_bad = fixture
        .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    let unchanged = models_after_bad["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(pro_model_id))
        .unwrap();
    assert_eq!(unchanged["tools"], json!(true));
    assert_ne!(
        unchanged["pricing"]["input"],
        json!(99_000_000),
        "rejected PATCH must not half-persist pricing changes"
    );
}

#[tokio::test]
async fn deleted_space_model_in_automation_is_not_misclassified_as_quota_exceeded() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("builder@example.com", 2).await;

    // Operator publishes a Deployment Model, while Space has $0 Deployment credit.
    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Hosted OpenAI",
                "protocol": "chat_completions",
                "base_url": "https://api.openai.com/v1",
                "api_key": "sk-operator-secret-key",
                "models": [
                    {
                        "name": "hosted-pro",
                        "tools": true,
                        "pricing": { "input": 2000000, "output": 8000000 },
                        "published": true
                    }
                ]
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);

    // Member creates a Space with $0 Deployment credit and opens it.
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "SpaceWithDeletedModel" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id: Id = created["space"]["id"].as_str().unwrap().parse().unwrap();
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("Space is open");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("Space owner");

    // Owner connects a Space Provider with a custom Space Model, creates a Bot pinned
    // to that Space Model, creates an Automation, and then deletes the Space Provider.
    let added_provider = execute_test_command(
        &server,
        &owner_local,
        CommandCall::ProviderAdd(neha::surface::ProviderAdd {
            name: None,
            declarations: vec![neha::surface::ModelDeclaration {
                name: "ephemeral-space-model".to_owned(),
                overrides: neha::surface::ModelOverrides {
                    context_limit: Some(128_000),
                    max_output: Some(4_096),
                    reads_images: Some(false),
                    tools: Some(true),
                    thinking: None,
                    pricing: Some(ModelPricing::free()),
                    speech: None,
                    enabled: None,
                },
            }],
            metadata_vendor: None,
            protocol: neha::surface::ProviderProtocol::ChatCompletions,
            base_url: "https://space-provider.example.com/v1".to_owned(),
            api_key: "sk-space-secret".to_owned(),
            default_model: Some("ephemeral-space-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await
    .expect("add Space Provider");
    let space_provider_id: Id = serde_json::from_value(added_provider["provider"].clone()).unwrap();
    let space_model_id: Id =
        serde_json::from_value(added_provider["models"][0]["id"].clone()).unwrap();

    let bot_res = execute_test_command(
        &server,
        &owner_local,
        CommandCall::BotCreate(neha::surface::BotCreate {
            description: None,
            name: "BotWithDeletedModel".to_owned(),
            model: Some(space_model_id),
            computer: None,
            thinking: None,
            instructions: None,
            picture: None,
        }),
    )
    .await
    .expect("create Bot");
    let bot_id: Id = serde_json::from_value(bot_res["bot"]["id"].clone()).unwrap();
    let chat_id: Id = serde_json::from_value(bot_res["chat"]["id"].clone()).unwrap();

    let work = neha_space::server::test_support::create_automation_for_test(
        &server,
        Id::new(),
        format!("automation-create:{}", Id::new()),
        bot_id,
        chat_id,
        owner_local.id,
        "Deleted model schedule".to_owned(),
        neha::record::AutomationTrigger::Schedule(neha::record::AutomationSchedule {
            every_seconds: Some(300),
            ..neha::record::AutomationSchedule::default()
        }),
        "do work".to_owned(),
        "UTC".to_owned(),
    )
    .await
    .expect("create Automation");

    // Delete the Space Provider so `space_model_id` no longer exists.
    execute_test_command(
        &server,
        &owner_local,
        CommandCall::ProviderRemove {
            provider: space_provider_id,
        },
    )
    .await
    .expect("remove Space Provider");

    // Firing the Automation must NOT falsely skip as `QuotaExceeded` (which used to
    // happen when any unknown bot model ID defaulted to ProviderScope::Deployment).
    let fired = neha_space::server::test_support::fire_automation_for_test(
        &server,
        work,
        neha::time::Timestamp::now(),
        true,
    )
    .await
    .expect("fire Automation");
    assert!(
        matches!(fired, Some(neha::record::AutomationOutcome::Started { .. })),
        "deleted Space Model must queue and fail with missing-model semantics, not QuotaExceeded: {fired:?}"
    );
}

#[tokio::test]
async fn hosted_compute_policy_debits_and_admin_breakdown() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (member, member_cookie) = fixture.account_cookie("compute@example.com", 4).await;

    // A funded Account & Space for the billing assertions.
    let funded = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "default_initial_credit_micro_usd": 5_000_000 }),
        )
        .await;
    assert_eq!(funded.status(), StatusCode::OK);
    let space = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "Compute" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id: Id = space["space"]["id"].as_str().unwrap().parse().unwrap();

    // A second Account without a credit row proves Hosted Compute alone makes a
    // credit summary available without changing the Model-only `None` branch.
    let zeroed = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "default_initial_credit_micro_usd": 0 }),
        )
        .await;
    assert_eq!(zeroed.status(), StatusCode::OK);
    let (unfunded_account, unfunded_cookie) =
        fixture.account_cookie("unfunded@example.com", 4).await;
    let unfunded = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&unfunded_cookie),
            json!({ "name": "Unfunded" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let unfunded_id: Id = unfunded["space"]["id"].as_str().unwrap().parse().unwrap();

    let hosting = Arc::clone(&fixture._running.hosting);
    let member_subject = hosting.cp.subject(space_id, member.id);
    let unfunded_subject = hosting.cp.subject(unfunded_id, unfunded_account.id);

    // 1. Hosted Compute is Free, and an unpriced Deployment still reports no
    //    credit summary for an Account that has none.
    assert_eq!(
        hosting.compute_policy(space_id).await.unwrap(),
        ComputePolicy::free()
    );
    assert!(
        hosting
            .account_credit(unfunded_id, Some(unfunded_subject.clone()))
            .await
            .unwrap()
            .is_none()
    );

    // 2. Operator prices Hosted Compute and flips the deployment-wide pause.
    let priced = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "hosted_compute_rate_micro_usd_per_hour": 60_000,
                "hosted_compute_paused": true,
            }),
        )
        .await;
    assert_eq!(priced.status(), StatusCode::OK);
    let priced: Value = priced.json().await.unwrap();
    assert_eq!(
        priced["config"]["hosted_compute_rate_micro_usd_per_hour"],
        json!(60_000)
    );
    assert_eq!(
        priced["config"]["hosted_compute_rate_configured"],
        json!(true)
    );
    assert_eq!(priced["config"]["hosted_compute_paused"], json!(true));
    assert_eq!(
        hosting.compute_policy(space_id).await.unwrap(),
        ComputePolicy {
            rate_micro_usd_per_hour: 60_000,
            paused: true,
        }
    );
    assert!(
        hosting
            .account_credit(unfunded_id, Some(unfunded_subject.clone()))
            .await
            .unwrap()
            .is_some(),
        "a priced Hosted Compute deployment must surface a zero-credit summary"
    );

    // 3. An absurd rate is refused without changing the stored rate.
    let too_large = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "hosted_compute_rate_micro_usd_per_hour": 1_000_000_001u64 }),
        )
        .await;
    assert_eq!(too_large.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        hosting
            .compute_policy(space_id)
            .await
            .unwrap()
            .rate_micro_usd_per_hour,
        60_000
    );

    // 4. Debits are idempotent and keep compute and Model spend apart.
    let now = neha::time::Timestamp::now();
    let computer_id = Id::new();
    let debit = |session: &str, slice_index: u64, duration_seconds: u64, cost_micro_usd: u64| {
        ComputeUsageDebit {
            idempotency_key: format!("compute:{space_id}:{session}:{slice_index}"),
            space_id,
            subject: Some(member_subject.clone()),
            computer_id,
            session_id: session.to_owned(),
            slice_index,
            duration_seconds,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd,
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
        }
    };
    let first = hosting
        .record_compute_debit(debit("session-1", 0, 1800, 30_000))
        .await
        .expect("first compute debit");
    assert_eq!(first.granted_micro_usd, 5_000_000);
    assert_eq!(first.spent_micro_usd, 30_000);
    assert_eq!(first.compute_spent_micro_usd, 30_000);
    assert_eq!(first.model_spent_micro_usd, 0);
    assert_eq!(first.remaining_micro_usd, 4_970_000);
    assert!(
        !first.global_paused,
        "the Model pause flag must stay separate from the Hosted Compute pause"
    );
    assert!(!first.exhausted);

    let replay = hosting
        .record_compute_debit(debit("session-1", 0, 1800, 30_000))
        .await
        .expect("idempotent replay");
    assert_eq!(replay.spent_micro_usd, 30_000);
    assert_eq!(replay.compute_spent_micro_usd, 30_000);

    // 5. A Model debit shares the same Account pool and the split stays exact.
    hosting
        .record_debit(DeploymentUsageDebit {
            idempotency_key: format!("{space_id}:{}:chat:1", Id::new()),
            space_id,
            subject: Some(member_subject.clone()),
            provider_id: Id::new(),
            model_id: None,
            model_name: "hosted-pro".to_owned(),
            usage: Usage {
                uncached_input: 500_000,
                output: 250_000,
                ..Usage::default()
            },
            cost_micro_usd: 3_000_000,
            cache_savings_micro_usd: 0,
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
        })
        .await
        .expect("model debit");
    let credit = hosting
        .account_credit(space_id, Some(member_subject.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credit.spent_micro_usd, 3_030_000);
    assert_eq!(credit.compute_spent_micro_usd, 30_000);
    assert_eq!(credit.model_spent_micro_usd, 3_000_000);
    assert_eq!(credit.remaining_micro_usd, 1_970_000);

    // A second live session adds one more slice.
    hosting
        .record_compute_debit(debit("session-2", 0, 1800, 30_000))
        .await
        .expect("second compute session");

    // 6. Admin credits expose compute totals and per-Account runtime.
    let overview = fixture
        .get("/api/host/admin/credits", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(overview["total_compute_spent_micro_usd"], json!(60_000));
    assert_eq!(overview["total_compute_seconds"], json!(3600));
    assert_eq!(
        overview["compute_supported"],
        json!(true),
        "a multi-Space deployment configures Hosted Compute over HTTP"
    );
    let row = overview["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account_id"] == json!(member.id))
        .expect("Account credit row");
    assert_eq!(row["compute_spent_micro_usd"], json!(60_000));
    assert_eq!(row["compute_seconds"], json!(3600));
    assert_eq!(row["spent_micro_usd"], json!(3_060_000));

    // 7. Admin usage aggregates compute cost, sessions, days, and Computers.
    // Query a 30-day rolling window rather than calendar `month` so a test
    // that crosses UTC midnight on the last day of a month still includes the
    // debits stamped with `now` above.
    let usage = fixture
        .get(
            "/api/host/admin/usage?period=30d",
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(usage["model_cost_micro_usd"], json!(3_000_000));
    assert_eq!(usage["compute_cost_micro_usd"], json!(60_000));
    assert_eq!(usage["total_cost_micro_usd"], json!(3_060_000));
    assert_eq!(usage["compute_seconds"], json!(3600));
    assert_eq!(usage["compute_sessions"], json!(2));
    let computer = usage["by_computer"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["computer_id"] == json!(computer_id))
        .expect("Computer usage row");
    assert_eq!(computer["space_id"], json!(space_id));
    assert_eq!(computer["sessions"], json!(2));
    assert_eq!(computer["seconds"], json!(3600));
    assert_eq!(computer["cost_micro_usd"], json!(60_000));
    let day = usage["daily"]
        .as_array()
        .unwrap()
        .iter()
        .find(|point| point["day"] == json!(now.date()))
        .expect("today's daily point");
    assert_eq!(day["compute_cost_micro_usd"], json!(60_000));
    assert_eq!(day["compute_seconds"], json!(3600));
    assert_eq!(
        day["cost_micro_usd"],
        json!(3_060_000),
        "a day's total covers Model and Hosted Compute together"
    );
    let space_row = usage["by_space"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["space_id"] == json!(space_id))
        .expect("Space usage row");
    assert_eq!(
        space_row["cost_micro_usd"],
        json!(3_060_000),
        "a Space's cost is Models + Hosted Compute"
    );
    assert_eq!(space_row["compute_cost_micro_usd"], json!(60_000));
    assert_eq!(space_row["compute_seconds"], json!(3600));

    // 7b. `kind` selects one usage family server-side, so `neha operator
    // usage --kind` reports the same filtered values in text and JSON.
    let models_only = fixture
        .get(
            "/api/host/admin/usage?period=30d&kind=model",
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(models_only["total_cost_micro_usd"], json!(3_000_000));
    assert_eq!(models_only["model_cost_micro_usd"], json!(3_000_000));
    assert_eq!(models_only["compute_cost_micro_usd"], json!(0));
    assert_eq!(models_only["compute_seconds"], json!(0));
    assert!(
        models_only["by_computer"].as_array().unwrap().is_empty(),
        "a Models-only report omits Computers"
    );
    let model_day = models_only["daily"]
        .as_array()
        .unwrap()
        .iter()
        .find(|point| point["day"] == json!(now.date()))
        .expect("today's Model point");
    assert_eq!(model_day["cost_micro_usd"], json!(3_000_000));
    let model_space_row = models_only["by_space"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["space_id"] == json!(space_id))
        .expect("the Models-only Space row");
    assert_eq!(
        model_space_row["cost_micro_usd"],
        json!(3_000_000),
        "a Models-only report counts only Model spend per Space"
    );

    let compute_only = fixture
        .get(
            "/api/host/admin/usage?period=30d&kind=compute",
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(compute_only["total_cost_micro_usd"], json!(60_000));
    assert_eq!(compute_only["model_cost_micro_usd"], json!(0));
    assert_eq!(compute_only["compute_cost_micro_usd"], json!(60_000));
    assert_eq!(compute_only["calls"], json!(0));
    assert!(
        compute_only["by_model"].as_array().unwrap().is_empty(),
        "a Computers-only report omits Models"
    );
    let compute_day = compute_only["daily"]
        .as_array()
        .unwrap()
        .iter()
        .find(|point| point["day"] == json!(now.date()))
        .expect("today's Compute point");
    assert_eq!(compute_day["cost_micro_usd"], json!(60_000));
    let compute_space_row = compute_only["by_space"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["space_id"] == json!(space_id))
        .expect("the Computers-only Space row");
    assert_eq!(
        compute_space_row["cost_micro_usd"],
        json!(60_000),
        "a Computers-only report's per-Space cost equals its Compute cost"
    );
    assert_eq!(compute_space_row["compute_cost_micro_usd"], json!(60_000));

    let invalid_kind = fixture
        .get(
            "/api/host/admin/usage?period=month&kind=banana",
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(invalid_kind.status(), StatusCode::BAD_REQUEST);

    // 7c. A Free (`$0/hr`) slice records usage without fabricating a credit
    //     balance that would render as an exhausted `$0/$0` pool.
    let unpriced = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "hosted_compute_rate_micro_usd_per_hour": 0,
                "hosted_compute_paused": false,
            }),
        )
        .await;
    assert_eq!(unpriced.status(), StatusCode::OK);
    let free_slice = hosting
        .record_compute_debit(ComputeUsageDebit {
            idempotency_key: format!("compute:{unfunded_id}:free:0"),
            space_id: unfunded_id,
            subject: Some(unfunded_subject.clone()),
            computer_id: Id::new(),
            session_id: "free".to_owned(),
            slice_index: 0,
            duration_seconds: 60,
            rate_micro_usd_per_hour: 0,
            cost_micro_usd: 0,
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
        })
        .await
        .expect("a Free slice debits nothing");
    assert_eq!(free_slice.spent_micro_usd, 0);
    assert!(
        hosting
            .account_credit(unfunded_id, Some(unfunded_subject.clone()))
            .await
            .unwrap()
            .is_none(),
        "a $0 slice must leave an absent balance absent"
    );

    // 8. Overspending past the grant reports zero remaining and exhausted.
    let overdraft = hosting
        .record_compute_debit(debit("session-2", 1, 3600, 60_000_000))
        .await
        .expect("overdraft debit");
    assert_eq!(overdraft.spent_micro_usd, 63_060_000);
    assert_eq!(overdraft.compute_spent_micro_usd, 60_060_000);
    assert_eq!(overdraft.remaining_micro_usd, 0);
    assert!(overdraft.exhausted);
    assert!(!overdraft.low_credit);

    // Suspending the Account keeps the Model-side flags visible on the summary.
    let suspended = fixture
        .patch(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "suspended": true }),
        )
        .await;
    assert_eq!(suspended.status(), StatusCode::OK);
    let suspended = hosting
        .account_credit(space_id, Some(member_subject.clone()))
        .await
        .unwrap()
        .unwrap();
    assert!(suspended.suspended);
    assert!(suspended.exhausted);
    assert_eq!(suspended.compute_spent_micro_usd, 60_060_000);
}

/// Serves one OpenAI-style Model listing so discovery runs against a local endpoint.
async fn listing_server(listing: Value) -> (String, tokio::task::JoinHandle<()>) {
    let app = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(move || {
            let listing = listing.clone();
            async move { axum::Json(listing) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Model listing listener");
    let address = listener.local_addr().expect("a Model listing address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}/v1"), task)
}

#[tokio::test]
async fn deployment_provider_preview_lists_models_without_persisting() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("previewer@example.com", 1).await;
    let (base_url, listing_task) = listing_server(json!({
        "data": [
            {
                "id": "atlas",
                "name": "Atlas",
                "context_window": 200_000,
                "max_output_tokens": 8_192,
            },
            {
                "id": "borealis",
                "name": "Borealis",
                "context_window": 128_000,
            },
        ],
    }))
    .await;

    // 1. Only an Operator may preview an endpoint.
    let refused = fixture
        .post(
            "/api/host/admin/providers/preview",
            DOMAIN,
            Some(&member_cookie),
            json!({
                "base_url": base_url,
                "protocol": "chat_completions",
                "api_key": "sk-preview-secret",
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    // 2. The preview lists the endpoint's Models and capacities.
    let preview = fixture
        .post(
            "/api/host/admin/providers/preview",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "base_url": base_url,
                "protocol": "chat_completions",
                "api_key": "sk-preview-secret",
            }),
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let body = preview.json::<Value>().await.expect("a preview");
    let models = body["models"].as_array().expect("previewed Models");
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["name"], json!("atlas"));
    assert_eq!(models[0]["display_name"], json!("Atlas"));
    assert_eq!(models[0]["context_limit"], json!(200_000));
    assert_eq!(models[0]["max_output"], json!(8_192));
    assert_eq!(models[1]["name"], json!("borealis"));
    assert_eq!(models[1]["max_output"], json!(null));
    assert!(
        !body.to_string().contains("sk-preview-secret"),
        "the preview must not return the API key: {body}"
    );

    // 3. Previewing writes neither Providers nor Models.
    let providers = fixture
        .get("/api/host/admin/providers", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("providers");
    assert_eq!(providers["providers"], json!([]));
    let models = fixture
        .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("models");
    assert_eq!(models["models"], json!([]));

    // 4. An unreachable endpoint is a 400 invalid_argument, not a 500.
    let unreachable = fixture
        .post(
            "/api/host/admin/providers/preview",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "base_url": "http://127.0.0.1:1/v1",
                "protocol": "chat_completions",
                "api_key": "sk-preview-secret",
            }),
        )
        .await;
    assert_eq!(unreachable.status(), StatusCode::BAD_REQUEST);
    let error = unreachable.json::<Value>().await.expect("an error");
    assert_eq!(error["code"], json!("invalid_argument"));
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "the preview failure names a reason: {error}"
    );

    listing_task.abort();
}

#[tokio::test]
async fn stopping_and_draining_a_space_flush_its_live_compute_session() {
    let clock = Arc::new(neha::clock::ManualClock::default());
    let worker_config = neha_supervisor_client::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "supervisor-token",
        false,
        Duration::from_secs(1),
    );
    let fixture = Fixture::builder()
        .worker_config(worker_config)
        .clock(Arc::clone(&clock) as Arc<dyn neha::clock::Clock>)
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let hosting = Arc::clone(&fixture._running.hosting);
    let owner = Id::new();

    // Both single-Space teardown paths (delete/freeze and the bounded Pod
    // drain) must settle an open Hosted Compute session while the Space store
    // is still open, after the accepted socket handlers have ended.
    for stop in [true, false] {
        let space = fixture.create_space(&root_cookie, "Compute Teardown").await;
        let space_id: Id = space["id"]
            .as_str()
            .expect("a Space id")
            .parse()
            .expect("a Space key");
        let address = space["address"].as_str().expect("a Space address");
        let computer = Id::new();
        let runtime = hosting
            .open_runtime(address)
            .await
            .expect("the Space opens");
        let meter = neha_space::server::test_support::compute_meter(&runtime.server)
            .expect("a worker-backed Space meters Compute");
        let _ = meter
            .on_connected(computer, owner, "Default Computer".to_owned(), true, || {
                true
            })
            .await;
        // A whole second must elapse or the forced settlement has no slice to
        // write.
        clock.advance(Duration::from_secs(2));
        if stop {
            hosting.stop_space_runtime(space_id).await;
        } else {
            hosting
                .drain_space(
                    space_id,
                    Some(crate::runtime::SpaceDrain::restart(Duration::from_millis(
                        50,
                    ))),
                )
                .await;
        }
        assert!(
            !hosting.spaces.read().await.contains_key(&space_id),
            "the Space runtime was removed (stop={stop})"
        );
        let rows = hosting
            .cp
            .store()
            .list_host_compute_usage(None, Some(space_id))
            .await
            .expect("the Control Plane compute ledger");
        assert_eq!(rows.len(), 1, "stop={stop}");
        assert_eq!(rows[0].computer_id, computer);
        assert!(
            rows[0].duration_seconds >= 1,
            "the final slice is billed: {rows:?}"
        );
    }
}

#[tokio::test]
async fn deployment_provider_add_keeps_only_selected_discovered_models() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (base_url, listing_task) = listing_server(json!({
        "data": [
            { "id": "atlas", "context_window": 200_000 },
            { "id": "borealis", "context_window": 128_000 },
            { "id": "cirrus", "context_window": 8_192 },
        ],
    }))
    .await;

    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Selected Gateway",
                "protocol": "chat_completions",
                "base_url": base_url,
                "api_key": "sk-operator-secret",
                "discover": true,
                "selected_models": ["atlas", "borealis"],
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let added = added.json::<Value>().await.expect("an added Provider");
    let names: Vec<&str> = added["models"]
        .as_array()
        .expect("added Models")
        .iter()
        .map(|model| model["name"].as_str().expect("a Model name"))
        .collect();
    assert_eq!(names, ["atlas", "borealis"]);
    assert!(
        !added.to_string().contains("sk-operator-secret"),
        "the added Provider never returns its API key"
    );

    let listed = fixture
        .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("models");
    let listed_names: Vec<&str> = listed["models"]
        .as_array()
        .expect("listed Models")
        .iter()
        .map(|model| model["name"].as_str().expect("a Model name"))
        .collect();
    assert_eq!(listed_names, ["atlas", "borealis"]);

    // A selected name the endpoint never lists is refused instead of skipped.
    let unknown = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Missing Model",
                "protocol": "chat_completions",
                "base_url": base_url,
                "api_key": "sk-other-secret",
                "discover": true,
                "selected_models": ["atlas", "never-listed"],
            }),
        )
        .await;
    assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
    let error = unknown.json::<Value>().await.expect("an error");
    assert_eq!(error["code"], json!("invalid_argument"));
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("never-listed")),
        "the refusal names the unknown Model: {error}"
    );

    listing_task.abort();
}

#[tokio::test]
async fn billing_policy_pause_and_space_suspend_wake_open_space_workers() {
    let worker_config = neha_supervisor_client::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "supervisor-token",
        false,
        Duration::from_secs(3600),
    );
    let fixture = Fixture::builder()
        .worker_config(worker_config)
        .start()
        .await;
    let root_cookie = fixture.set_up().await;
    let hosting = Arc::clone(&fixture._running.hosting);

    let space = fixture
        .create_space(&root_cookie, "Compute Policy Wake")
        .await;
    let space_id: Id = space["id"]
        .as_str()
        .expect("a Space id")
        .parse()
        .expect("a Space key");
    let owner_account_id = hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("read space")
        .expect("space exists")
        .owner_account_id;
    let address = space["address"].as_str().expect("a Space address");
    let runtime = hosting
        .open_runtime(address)
        .await
        .expect("the Space opens");
    let worker = neha_space::server::test_support::worker_runtime(&runtime.server)
        .expect("a worker-backed Space exposes its WorkerRuntime");
    let meter = neha_space::server::test_support::compute_meter(&runtime.server)
        .expect("a worker-backed Space meters Compute");
    let computer = Id::new();
    let owner = runtime
        .server
        .identity
        .owner_account()
        .await
        .expect("owner lookup")
        .expect("owner exists")
        .id;
    let _ = meter
        .on_connected(computer, owner, "Desktop".to_owned(), true, || true)
        .await;
    assert!(!worker.is_draining(computer));

    // Pausing Hosted Compute wakes the open Space immediately via SpaceControl
    // without waiting for the 60-second settlement interval.
    let paused = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "hosted_compute_paused": true }),
        )
        .await;
    assert_eq!(paused.status(), StatusCode::OK);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !worker.is_draining(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "pausing Hosted Compute did not wake the open Space's WorkerRuntime"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Unpause, clear drain, and verify Account-level suspend also wakes the open Space.
    let unpaused = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "hosted_compute_paused": false }),
        )
        .await;
    assert_eq!(unpaused.status(), StatusCode::OK);
    worker.clear_draining(computer);
    assert!(!worker.is_draining(computer));

    let suspended = fixture
        .patch(
            &format!("/api/host/admin/credits/{owner_account_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "suspended": true }),
        )
        .await;
    assert_eq!(suspended.status(), StatusCode::OK);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !worker.is_draining(computer) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "suspending Account credit did not wake the open Space's WorkerRuntime"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn admin_provider_update_and_test_routes_enforce_operator_and_update_state() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture
        .account_cookie("provider-editor@example.com", 1)
        .await;
    let (base_url, listing_task) = listing_server(json!({
        "data": [
            { "id": "atlas", "name": "Atlas", "context_window": 128_000 }
        ],
    }))
    .await;

    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Original Provider",
                "protocol": "chat_completions",
                "base_url": base_url,
                "api_key": "sk-initial-key",
                "models": [
                    {
                        "name": "atlas",
                        "tools": true,
                        "pricing": { "input": 0, "output": 0 },
                        "published": true
                    }
                ]
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let added_json: Value = added.json().await.unwrap();
    let provider_id = added_json["provider"]["id"].as_str().unwrap().to_owned();
    let patch_path = format!("/api/host/admin/providers/{provider_id}");
    let test_path = format!("/api/host/admin/providers/{provider_id}/test");

    // 1. Non-Operator cannot edit or test a Deployment Provider.
    assert_eq!(
        fixture
            .patch(
                &patch_path,
                DOMAIN,
                Some(&member_cookie),
                json!({ "enabled": false })
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(&test_path, DOMAIN, Some(&member_cookie), json!({}))
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // 2. Empty patch is rejected.
    assert_eq!(
        fixture
            .patch(&patch_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    // 3. Test succeeds against live listing server.
    let tested = fixture
        .post(&test_path, DOMAIN, Some(&root_cookie), json!({}))
        .await;
    assert_eq!(tested.status(), StatusCode::OK);
    let tested_json: Value = tested.json().await.unwrap();
    assert_eq!(tested_json["ok"], json!(true));
    assert_eq!(tested_json["model_count"], json!(1));
    assert!(tested_json.get("error").is_none() || tested_json["error"].is_null());

    // 4. Patch updates name, enabled, and rotates key without leaking it.
    let updated = fixture
        .patch(
            &patch_path,
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Renamed Provider",
                "api_key": "sk-rotated-secret-key",
                "enabled": false
            }),
        )
        .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated_json: Value = updated.json().await.unwrap();
    assert_eq!(updated_json["provider"]["name"], json!("Renamed Provider"));
    assert_eq!(updated_json["provider"]["enabled"], json!(false));
    assert_eq!(updated_json["provider"]["model_count"], json!(1));
    assert_eq!(updated_json["provider"]["published_count"], json!(1));
    assert!(!updated_json.to_string().contains("sk-rotated-secret-key"));

    // 5. Pointing base_url to an unreachable port reports ok=false cleanly.
    let updated_url = fixture
        .patch(
            &patch_path,
            DOMAIN,
            Some(&root_cookie),
            json!({ "base_url": "http://127.0.0.1:1/v1", "enabled": true }),
        )
        .await;
    assert_eq!(updated_url.status(), StatusCode::OK);
    let failed_test = fixture
        .post(&test_path, DOMAIN, Some(&root_cookie), json!({}))
        .await;
    assert_eq!(failed_test.status(), StatusCode::OK);
    let failed_json: Value = failed_test.json().await.unwrap();
    assert_eq!(failed_json["ok"], json!(false));
    assert_eq!(failed_json["model_count"], json!(0));
    assert!(failed_json["error"].as_str().is_some_and(|e| !e.is_empty()));
    assert!(!failed_json.to_string().contains("sk-rotated-secret-key"));

    listing_task.abort();
}

#[tokio::test]
async fn shared_space_bills_each_member_independently_and_isolates_space_usage() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    // Configure $5.00 one-time Account initial credit + $0.06/hr Hosted Compute + published Model.
    assert_eq!(
        fixture
            .patch(
                "/api/host/admin/billing/config",
                DOMAIN,
                Some(&root_cookie),
                json!({
                    "default_initial_credit_micro_usd": 5_000_000,
                    "hosted_compute_rate_micro_usd_per_hour": 60_000,
                }),
            )
            .await
            .status(),
        StatusCode::OK
    );
    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Hosted",
                "protocol": "chat_completions",
                "base_url": "https://api.example.com/v1",
                "api_key": "sk-hosted",
                "models": [{
                    "name": "hosted-pro",
                    "tools": true,
                    "pricing": { "input": 2_000_000, "output": 8_000_000 },
                    "published": true
                }]
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let added_json: Value = added.json().await.unwrap();
    let provider_id: Id = added_json["provider"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let model_id: Id = added_json["models"][0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Create Owner A (direct fixture helper) and Member B via real Account invitation redemption with quota=0.
    let (owner_a, owner_a_cookie) = fixture.account_cookie("owner-a@example.com", 4).await;
    let invite_resp = fixture
        .post(
            "/api/host/invitations",
            DOMAIN,
            Some(&root_cookie),
            json!({ "quota": 1 }),
        )
        .await;
    assert_eq!(invite_resp.status(), StatusCode::OK);
    let invite_json: Value = invite_resp.json().await.unwrap();
    let account_invite_token = invite_json["url"]
        .as_str()
        .unwrap()
        .split('#')
        .nth(1)
        .unwrap();
    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": account_invite_token,
                "email": "member-b@example.com",
                "display_name": "Member B",
                "password": "member-b-strong-password",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let member_b_cookie = session_cookie(&redeemed, "__Host-neha_host");
    let redeemed_json: Value = redeemed.json().await.unwrap();
    let member_b_id: Id = redeemed_json["id"].as_str().unwrap().parse().unwrap();

    // Member B received initial credit on Account creation without creating any Space.
    let member_b_billing = fixture
        .get(
            "/api/host/billing?period=30d",
            DOMAIN,
            Some(&member_b_cookie),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        member_b_billing["credit"]["granted_micro_usd"],
        json!(5_000_000),
        "new verified Account receives initial credit immediately without owning a Space"
    );

    // Owner A creates a Space and invites Member B.
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&owner_a_cookie),
            json!({ "name": "Shared Team" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id: Id = created["space"]["id"].as_str().unwrap().parse().unwrap();
    let invitation = fixture
        .create_space_invitation(&owner_a_cookie, &space_id.to_string())
        .await;
    let invite_token = invitation["url"]
        .as_str()
        .expect("space invitation URL")
        .split('#')
        .nth(1)
        .expect("space invitation token");
    let accepted = fixture
        .post(
            "/api/host/space-invitations/accept",
            DOMAIN,
            Some(&member_b_cookie),
            json!({ "token": invite_token }),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);

    let hosting = Arc::clone(&fixture._running.hosting);
    let subject_a = hosting.cp.subject(space_id, owner_a.id);
    let subject_b = hosting.cp.subject(space_id, member_b_id);
    let now = neha::time::Timestamp::now();

    // Member B incurs $1.50 Deployment Model spend and $0.03 Hosted Compute spend in Owner A's Space.
    hosting
        .record_debit(DeploymentUsageDebit {
            idempotency_key: format!("{space_id}:member-b:model:1"),
            space_id,
            subject: Some(subject_b.clone()),
            provider_id,
            model_id: Some(model_id),
            model_name: "hosted-pro".to_owned(),
            usage: Usage {
                uncached_input: 500_000,
                output: 62_500,
                ..Usage::default()
            },
            cost_micro_usd: 1_500_000,
            cache_savings_micro_usd: 0,
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
        })
        .await
        .unwrap();
    hosting
        .record_compute_debit(ComputeUsageDebit {
            idempotency_key: format!("compute:{space_id}:member-b:0"),
            space_id,
            subject: Some(subject_b.clone()),
            computer_id: Id::new(),
            session_id: "member-b-session".to_owned(),
            slice_index: 0,
            duration_seconds: 1800,
            rate_micro_usd_per_hour: 60_000,
            cost_micro_usd: 30_000,
            created_at: now.as_microseconds(),
            month_key: now.utc_month_key(),
            day_key: now.date(),
        })
        .await
        .unwrap();

    // Owner A's Account credit is completely untouched ($5.00 remaining); Member B paid $1.53 ($3.47 remaining).
    let credit_a = hosting
        .account_credit(space_id, Some(subject_a))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credit_a.spent_micro_usd, 0);
    assert_eq!(credit_a.remaining_micro_usd, 5_000_000);

    let credit_b = hosting
        .account_credit(space_id, Some(subject_b))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credit_b.spent_micro_usd, 1_530_000);
    assert_eq!(credit_b.compute_spent_micro_usd, 30_000);
    assert_eq!(credit_b.remaining_micro_usd, 3_470_000);

    // Space Usage (`Space` scope) never leaks Account credit and excludes Account-billed spend.
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("Space is open");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("local Owner");
    let space_usage = execute_test_command(
        &server,
        &owner_local,
        CommandCall::UsageSummary(neha::surface::UsageSummaryRequest {
            scope: neha::surface::UsageQueryScope::Space,
            period: neha::surface::UsagePeriod::Month,
            kind: neha::usage::UsageKindFilter::All,
            bot: None,
        }),
    )
    .await
    .expect("space usage");
    assert_eq!(space_usage["deployment_credit"], json!(null));
    let space_quota = execute_test_command(&server, &owner_local, CommandCall::SpaceQuotaGet)
        .await
        .expect("space quota");
    assert_eq!(space_quota["deployment_credit"], json!(null));
}

#[tokio::test]
async fn account_level_reservations_block_concurrent_overdraft_across_spaces() {
    use neha::billing::QuotaRefusal;
    use neha::usage::ProviderScope;
    use neha_space::seam::DelegatedModels;

    let fixture = Fixture::start().await;
    let _root_cookie = fixture.set_up().await;
    let (owner, owner_cookie) = fixture.account_cookie("reserve-owner@example.com", 4).await;
    let hosting = Arc::clone(&fixture._running.hosting);
    let _ = hosting
        .cp
        .store()
        .grant_account_credit(owner.id, 1_000_000, Some("seed"), owner.id)
        .await
        .expect("grant $1.00");

    // Create two Spaces owned by the same HostAccount.
    let space_1_resp = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&owner_cookie),
            json!({ "name": "Space One" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_1_id: Id = space_1_resp["space"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let space_2_resp = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&owner_cookie),
            json!({ "name": "Space Two" }),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_2_id: Id = space_2_resp["space"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    let server_1 = fixture
        ._running
        .space_server_for_test(space_1_id)
        .await
        .expect("space 1 open");
    let server_2 = fixture
        ._running
        .space_server_for_test(space_2_id)
        .await
        .expect("space 2 open");
    let local_1 = server_1
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("space 1 owner");
    let local_2 = server_2
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("space 2 owner");
    let record_1 = server_1.store.record();
    let record_2 = server_2.store.record();
    let delegated: Arc<dyn DelegatedModels> = Arc::clone(&hosting) as Arc<dyn DelegatedModels>;
    let now = neha::time::Timestamp::now();

    // Space 1 reserves the full $1.00 remaining credit.
    let guard_1 = neha_record::billing::check_and_reserve_quota(
        neha_record::billing::QuotaCheckContext {
            store: record_1.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_1_id),
            subject_resolver: Some(&server_1.identity),
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: local_1.id,
            skip_when_low_budget: false,
            now,
        },
        1_000_000,
    )
    .await
    .expect("first reservation in Space 1 succeeds");
    assert!(guard_1.is_some());

    // While Space 1's reservation is still live, Space 2 must see the shared
    // Account-level pool and refuse a concurrent overdraft.
    let refusal = neha_record::billing::check_and_reserve_quota(
        neha_record::billing::QuotaCheckContext {
            store: record_2.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_2_id),
            subject_resolver: Some(&server_2.identity),
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: local_2.id,
            skip_when_low_budget: false,
            now,
        },
        500_000,
    )
    .await
    .expect_err("concurrent call in Space 2 must be blocked by Account-level reservation");
    assert!(matches!(
        refusal,
        QuotaRefusal::AccountCreditExhausted {
            granted_micro_usd: 1_000_000,
            spent_micro_usd: 1_000_000,
            for_owner: true,
        }
    ));

    // Once Space 1's guard drops, Space 2 can reserve again.
    drop(guard_1);
    let guard_2 = neha_record::billing::check_and_reserve_quota(
        neha_record::billing::QuotaCheckContext {
            store: record_2.as_ref(),
            delegated_models: Some(&delegated),
            space_id: Some(space_2_id),
            subject_resolver: Some(&server_2.identity),
            reservations: None,
            unsynced_deployment: None,
            worker_runtime: None,
            scope: ProviderScope::Deployment,
            model_name: "hosted-pro",
            model_priced: true,
            acting_user: local_2.id,
            skip_when_low_budget: false,
            now,
        },
        500_000,
    )
    .await
    .expect("Space 2 succeeds after Space 1 releases its guard");
    assert!(guard_2.is_some());
}

#[tokio::test]
async fn operator_custom_provider_and_free_model_enable_zero_config_invited_space() {
    use neha::usage::ProviderScope;
    use neha_space::seam::DelegatedModels;

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    // 1. Operator configures a custom Deployment Provider with metadata_vendor,
    //    custom context/output overrides, and a published Free (0-credit) model.
    let created = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Custom Relay",
                "protocol": "chat_completions",
                "base_url": "https://relay.example.test/v1",
                "api_key": "sk-relay-secret",
                "metadata_vendor": "openai",
                "default_context_limit": 64000,
                "default_max_output": 4096,
                "discover": false,
                "models": [
                    {
                        "name": "free-chat",
                        "display_name": "Free Chat",
                        "pricing": { "input": 0, "output": 0 },
                        "tools": true,
                        "published": true
                    }
                ]
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created_body: Value = created.json().await.unwrap();
    let provider_id = created_body["provider"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created_body["provider"]["vendor"], json!("openai"));
    assert_eq!(created_body["models"][0]["is_default"], json!(true));
    assert_eq!(created_body["models"][0]["context_limit"], json!(64000));
    assert_eq!(created_body["models"][0]["max_output"], json!(4096));

    // Operator can edit protocol, metadata_vendor, and add/remove models on the saved provider.
    let edited = fixture
        .patch(
            &format!("/api/host/admin/providers/{provider_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Relay Updated",
                "protocol": "openai_responses",
                "metadata_vendor": null
            }),
        )
        .await;
    assert_eq!(edited.status(), StatusCode::OK);
    let edited_body: Value = edited.json().await.unwrap();
    assert_eq!(edited_body["provider"]["name"], json!("Relay Updated"));
    assert_eq!(
        edited_body["provider"]["protocol"],
        json!("openai_responses")
    );
    assert_eq!(edited_body["provider"]["vendor"], json!(null));

    let added_model = fixture
        .post(
            &format!("/api/host/admin/providers/{provider_id}/models"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "name": "extra-draft", "display_name": "Extra Draft" }),
        )
        .await;
    assert_eq!(added_model.status(), StatusCode::OK);
    let added_model_id = added_model.json::<Value>().await.unwrap()["model"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let deleted_model = fixture
        .delete(
            &format!("/api/host/admin/models/{added_model_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(deleted_model.status(), StatusCode::NO_CONTENT);

    // 2. An invited User with 0 Account credits cannot call any new Operator admin route,
    //    and creates a Space with no Space Providers.
    let (member, member_cookie) = fixture.account_cookie("invited-zero@example.com", 2).await;
    let first_model_id = created_body["models"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/providers/test",
                DOMAIN,
                Some(&member_cookie),
                json!({ "base_url": "https://relay.example.test/v1", "protocol": "chat_completions", "api_key": "sk-x" }),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/admin/providers/{provider_id}/refresh"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/admin/providers/{provider_id}/models"),
                DOMAIN,
                Some(&member_cookie),
                json!({ "name": "forbidden-model" }),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .delete(
                &format!("/api/host/admin/models/{first_model_id}"),
                DOMAIN,
                Some(&member_cookie),
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let space_resp = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "Zero Config Space" }),
        )
        .await;
    assert_eq!(space_resp.status(), StatusCode::OK);
    let space_id: Id = space_resp.json::<Value>().await.unwrap()["space"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // 3. Inside that Space, the delegated catalog exposes the Free Deployment default
    //    as funded even with 0 Account credits, and pre-flight quota allows the call.
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("space open");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("space owner");
    let owner_subject = server
        .identity
        .delegated_subject(owner_local.id)
        .await
        .expect("delegated subject");
    let hosting = Arc::clone(&fixture._running.hosting);
    let catalog = hosting
        .catalog(space_id, owner_subject.clone())
        .await
        .expect("catalog read");
    assert!(
        catalog.funded,
        "a published Free (0-credit) default Deployment Model must be usable with 0 credits"
    );
    assert!(catalog.default_model_id.is_some());

    let delegated_ref: Arc<dyn DelegatedModels> = Arc::clone(&hosting) as Arc<dyn DelegatedModels>;
    let record = server.store.record();
    let run_preflight = || {
        neha_record::billing::check_quota_allowed_for_model(
            neha_record::billing::QuotaCheckContext {
                store: record.as_ref(),
                delegated_models: Some(&delegated_ref),
                space_id: Some(space_id),
                subject_resolver: Some(&server.identity),
                reservations: None,
                unsynced_deployment: None,
                worker_runtime: None,
                scope: ProviderScope::Deployment,
                model_name: "free-chat",
                model_priced: true,
                acting_user: owner_local.id,
                skip_when_low_budget: false,
                now: neha::time::Timestamp::now(),
            },
            true,
        )
    };
    let preflight = run_preflight().await;
    assert!(
        preflight.is_ok(),
        "free Deployment Model must pass pre-flight quota with 0 credits: {preflight:?}"
    );

    // 4. Global pause still blocks Free Deployment Models.
    let paused = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "managed_models_paused": true }),
        )
        .await;
    assert_eq!(paused.status(), StatusCode::OK);
    assert!(
        run_preflight().await.is_err(),
        "global pause must refuse Free Deployment Models"
    );
    let resumed = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "managed_models_paused": false }),
        )
        .await;
    assert_eq!(resumed.status(), StatusCode::OK);
    assert!(run_preflight().await.is_ok());

    // 5. Account suspension still blocks Free Deployment Models.
    let suspended = fixture
        .patch(
            &format!("/api/host/admin/credits/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "suspended": true }),
        )
        .await;
    assert_eq!(suspended.status(), StatusCode::OK);
    assert!(
        run_preflight().await.is_err(),
        "suspended Account must be refused Free Deployment Models"
    );
}

#[tokio::test]
async fn operator_provider_probe_and_refresh_enforce_v1_suggestion_origin_and_echo_redaction() {
    use axum::Router;
    use axum::extract::State as AxumState;
    use axum::http::HeaderMap;
    use axum::routing::get;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Clone)]
    struct MockState {
        echo: Arc<AtomicBool>,
        include_second: Arc<AtomicBool>,
    }

    let state = MockState {
        echo: Arc::new(AtomicBool::new(false)),
        include_second: Arc::new(AtomicBool::new(false)),
    };
    let app = Router::new()
        .route(
            "/v1/models",
            get(
                |AxumState(state): AxumState<MockState>, headers: HeaderMap| async move {
                    let auth = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .trim_start_matches("Bearer ")
                        .to_owned();
                    if state.echo.load(Ordering::SeqCst) {
                        return axum::Json(json!({ "data": [{ "id": format!("leak-{auth}") }] }));
                    }
                    let mut list = vec![json!({ "id": "alpha-chat" })];
                    if state.include_second.load(Ordering::SeqCst) {
                        list.push(json!({ "id": "beta-chat" }));
                    }
                    axum::Json(json!({ "data": list }))
                },
            ),
        )
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let base_no_v1 = format!("http://{addr}");
    let base_v1 = format!("http://{addr}/v1");
    let secret = "sk-probe-secret-never-echo-42";

    // 1. Probing without /v1 suggests /v1 cleanly.
    let missing_v1 = fixture
        .post(
            "/api/host/admin/providers/test",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "base_url": base_no_v1,
                "protocol": "chat_completions",
                "api_key": secret,
            }),
        )
        .await;
    assert_eq!(missing_v1.status(), StatusCode::OK);
    let body: Value = missing_v1.json().await.unwrap();
    assert_eq!(body["status"], json!("missing_v1"));
    assert_eq!(body["suggested_base_url"], json!(base_v1));

    // 2. Credential echo is caught on BOTH direct /v1 and /v1 fallback, never returning the secret.
    state.echo.store(true, Ordering::SeqCst);
    for url in [&base_no_v1, &base_v1] {
        let echo_resp = fixture
            .post(
                "/api/host/admin/providers/test",
                DOMAIN,
                Some(&root_cookie),
                json!({
                    "base_url": url,
                    "protocol": "chat_completions",
                    "api_key": secret,
                }),
            )
            .await;
        assert_eq!(echo_resp.status(), StatusCode::OK);
        let text = echo_resp.text().await.unwrap();
        assert!(
            !text.contains(secret),
            "echoed credential must never appear in probe response for {url}: {text}"
        );
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["status"], json!("credential_echo"));
        assert_eq!(parsed["ok"], json!(false));
    }

    // 3. Connect provider with discovery, refuse cross-origin saved-key probe, and refresh models.
    state.echo.store(false, Ordering::SeqCst);
    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Local Mock",
                "protocol": "chat_completions",
                "base_url": base_v1,
                "api_key": secret,
                "discover": true,
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let provider_id = added.json::<Value>().await.unwrap()["provider"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Cross-origin draft test with provider_id and no explicit api_key is refused.
    let cross_origin = fixture
        .post(
            "/api/host/admin/providers/test",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "provider_id": provider_id,
                "base_url": "https://other-host.example.test/v1",
            }),
        )
        .await;
    assert_eq!(cross_origin.status(), StatusCode::BAD_REQUEST);

    // Refresh picks up newly exposed model as draft.
    state.include_second.store(true, Ordering::SeqCst);
    let refreshed = fixture
        .post(
            &format!("/api/host/admin/providers/{provider_id}/refresh"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(refreshed.status(), StatusCode::OK);
    let refreshed_body: Value = refreshed.json().await.unwrap();
    assert_eq!(refreshed_body["added_count"], json!(1));

    // Refresh refuses credential echo without persisting it.
    state.echo.store(true, Ordering::SeqCst);
    let echo_refresh = fixture
        .post(
            &format!("/api/host/admin/providers/{provider_id}/refresh"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(echo_refresh.status(), StatusCode::BAD_REQUEST);
    let echo_refresh_text = echo_refresh.text().await.unwrap();
    assert!(!echo_refresh_text.contains(secret));

    server_task.abort();
}

#[tokio::test]
async fn operator_refresh_refuses_upstream_errors_and_custom_relay_404_catalog_dump() {
    use axum::Router;
    use axum::extract::State as AxumState;
    use axum::routing::get;
    use std::sync::atomic::{AtomicU16, Ordering};

    let status_code = Arc::new(AtomicU16::new(401));
    let app = Router::new()
        .route(
            "/v1/models",
            get(|AxumState(code): AxumState<Arc<AtomicU16>>| async move {
                StatusCode::from_u16(code.load(Ordering::SeqCst))
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
            }),
        )
        .with_state(Arc::clone(&status_code));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    // Connect a custom relay that borrows OpenAI metadata via `metadata_vendor`.
    let created = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Custom OpenAI Relay",
                "protocol": "chat_completions",
                "base_url": format!("http://{addr}/v1"),
                "api_key": "sk-relay-key",
                "metadata_vendor": "openai",
                "discover": false,
                "models": [{ "name": "relay-only" }]
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let provider_id = created.json::<Value>().await.unwrap()["provider"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 401, 500, and 404 on a custom relay must all fail with 400 and insert 0 models
    // (never falling back to the unrelated official OpenAI catalog).
    for upstream_code in [401u16, 500, 404] {
        status_code.store(upstream_code, Ordering::SeqCst);
        let resp = fixture
            .post(
                &format!("/api/host/admin/providers/{provider_id}/refresh"),
                DOMAIN,
                Some(&root_cookie),
                json!({}),
            )
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "refresh must fail on upstream {upstream_code}"
        );
        let listed: Value = fixture
            .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
            .await
            .json()
            .await
            .unwrap();
        let models = listed["models"].as_array().unwrap();
        assert_eq!(
            models.len(),
            1,
            "upstream {upstream_code} must not insert catalog models"
        );
        assert_eq!(models[0]["name"], json!("relay-only"));
    }

    server_task.abort();
}

#[tokio::test]
async fn operator_refresh_and_model_add_handle_concurrency_duplicates_and_deleted_provider() {
    use axum::Router;
    use axum::routing::get;

    let app = Router::new().route(
        "/v1/models",
        get(|| async { axum::Json(json!({ "data": [{ "id": "alpha" }, { "id": "beta" }] })) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let created = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Concurrent Mock",
                "protocol": "chat_completions",
                "base_url": format!("http://{addr}/v1"),
                "api_key": "sk-concurrent-key",
                "discover": false,
                "models": [{ "name": "alpha" }]
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let provider_id = created.json::<Value>().await.unwrap()["provider"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Two concurrent refreshes must both succeed cleanly and add `beta` exactly once.
    let refresh_path = format!("/api/host/admin/providers/{provider_id}/refresh");
    let (r1, r2) = tokio::join!(
        fixture.post(&refresh_path, DOMAIN, Some(&root_cookie), json!({})),
        fixture.post(&refresh_path, DOMAIN, Some(&root_cookie), json!({})),
    );
    assert_eq!(r1.status(), StatusCode::OK);
    assert_eq!(r2.status(), StatusCode::OK);
    let b1: Value = r1.json().await.unwrap();
    let b2: Value = r2.json().await.unwrap();
    let total_added = b1["added_count"].as_u64().unwrap() + b2["added_count"].as_u64().unwrap();
    assert_eq!(total_added, 1);

    // Duplicate manual model add returns 409 Conflict (never 500).
    let dup = fixture
        .post(
            &format!("/api/host/admin/providers/{provider_id}/models"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "name": "alpha" }),
        )
        .await;
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    // Deleting the provider makes subsequent refresh and add-model fail with 404
    // and leaves zero orphaned models.
    let deleted = fixture
        .delete(
            &format!("/api/host/admin/providers/{provider_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture
            .post(&refresh_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/admin/providers/{provider_id}/models"),
                DOMAIN,
                Some(&root_cookie),
                json!({ "name": "ghost" }),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let remaining: Value = fixture
        .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .unwrap();
    assert!(remaining["models"].as_array().unwrap().is_empty());

    server_task.abort();
}

#[tokio::test]
async fn operator_probe_handles_404_symmetrically_with_and_without_v1() {
    use axum::Router;

    let app = Router::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    for url in [format!("http://{addr}"), format!("http://{addr}/v1")] {
        let resp = fixture
            .post(
                "/api/host/admin/providers/test",
                DOMAIN,
                Some(&root_cookie),
                json!({
                    "base_url": url,
                    "protocol": "chat_completions",
                    "api_key": "sk-test",
                }),
            )
            .await;
        assert_eq!(resp.status(), StatusCode::OK, "probe for {url}");
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["ok"], json!(true), "ok for {url}");
        assert_eq!(
            body["status"],
            json!("unsupported_listing"),
            "status for {url}"
        );
        assert_eq!(body["http_status"], json!(404), "http_status for {url}");
        assert_eq!(
            body["suggested_base_url"],
            json!(null),
            "suggested for {url}"
        );
    }

    server_task.abort();
}

#[tokio::test]
async fn operator_add_provider_trims_whitespace_padded_api_key() {
    use axum::Router;
    use axum::http::HeaderMap;
    use axum::routing::get;

    let app = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            let auth = headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok());
            if auth != Some("Bearer sk-clean-secret") {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({ "error": "untrimmed key" })),
                );
            }
            (
                StatusCode::OK,
                axum::Json(json!({ "data": [{ "id": "trimmed-chat" }] })),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Padded Key Provider",
                "protocol": "chat_completions",
                "base_url": format!("http://{addr}/v1"),
                "api_key": "  sk-clean-secret \n",
                "discover": true,
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let body: Value = added.json().await.unwrap();
    let model_id: Id = body["models"][0]["id"].as_str().unwrap().parse().unwrap();

    // Publish the model and verify the sealed key opened at runtime is trimmed.
    let published = fixture
        .patch(
            &format!("/api/host/admin/models/{model_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({
                "pricing": { "input": 0, "output": 0 },
                "published": true,
            }),
        )
        .await;
    assert_eq!(published.status(), StatusCode::OK);

    let space_resp = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({ "name": "Trim Check" }),
        )
        .await;
    let space_id: Id = space_resp.json::<Value>().await.unwrap()["space"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let runtime = fixture
        ._running
        .hosting
        .resolve_runtime(space_id, model_id)
        .await
        .expect("resolve_runtime")
        .expect("published model resolves");
    assert_eq!(runtime.api_key, "sk-clean-secret");

    server_task.abort();
}

#[tokio::test]
async fn operator_add_model_on_disabled_provider_does_not_adopt_default() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    let created = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Disabled Target",
                "protocol": "chat_completions",
                "base_url": "https://disabled.example.test/v1",
                "api_key": "sk-disabled-provider",
                "discover": false,
                "models": [{ "name": "initial-draft", "published": false }]
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let provider_id = created.json::<Value>().await.unwrap()["provider"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Disable the provider before adding a published tool-capable model.
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/providers/{provider_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "enabled": false }),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);

    let added = fixture
        .post(
            &format!("/api/host/admin/providers/{provider_id}/models"),
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "published-on-disabled",
                "tools": true,
                "pricing": { "input": 0, "output": 0 },
                "published": true,
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let added_body: Value = added.json().await.unwrap();
    assert_eq!(added_body["model"]["is_default"], json!(false));

    let listed: Value = fixture
        .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(listed["config"]["default_model_id"], json!(null));
}

#[tokio::test]
async fn zero_credit_account_falls_back_to_free_deployment_model_even_when_default_is_paid() {
    use neha_space::seam::DelegatedModels;

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    // 1. Operator publishes a paid model (becomes default) AND a Free (0-credit) tool-capable model.
    let created = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Mixed Tier Gateway",
                "protocol": "chat_completions",
                "base_url": "https://mixed.example.test/v1",
                "api_key": "sk-mixed-secret",
                "discover": false,
                "models": [
                    {
                        "name": "pro-paid",
                        "display_name": "Pro Paid",
                        "pricing": { "input": 2000000, "output": 8000000 },
                        "tools": true,
                        "published": true
                    },
                    {
                        "name": "mini-free",
                        "display_name": "Mini Free",
                        "pricing": { "input": 0, "output": 0 },
                        "tools": true,
                        "published": true
                    }
                ]
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created_body: Value = created.json().await.unwrap();
    let models = created_body["models"].as_array().unwrap();
    let paid_id: Id = models.iter().find(|m| m["name"] == "pro-paid").unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let free_id: Id = models.iter().find(|m| m["name"] == "mini-free").unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Explicitly pin the paid model as Operator's Deployment default.
    let pinned = fixture
        .patch(
            &format!("/api/host/admin/models/{paid_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({ "is_default": true }),
        )
        .await;
    assert_eq!(pinned.status(), StatusCode::OK);

    // 2. An invited 0-credit user creates a Space and automatically receives the Free model
    //    as default (`funded = true`) instead of being blocked on the paid default.
    let (member, member_cookie) = fixture.account_cookie("mixed-zero@example.com", 2).await;
    let space_resp = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "Mixed Tier Space" }),
        )
        .await;
    assert_eq!(space_resp.status(), StatusCode::OK);
    let space_id: Id = space_resp.json::<Value>().await.unwrap()["space"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("space open");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("space owner");
    let owner_subject = server
        .identity
        .delegated_subject(owner_local.id)
        .await
        .expect("delegated subject");
    let hosting = Arc::clone(&fixture._running.hosting);

    let catalog_zero = hosting
        .catalog(space_id, owner_subject.clone())
        .await
        .expect("catalog at 0 credits");
    assert!(
        catalog_zero.funded,
        "0-credit Account must be funded when a published Free tool-capable Deployment Model exists"
    );
    assert_eq!(
        catalog_zero.default_model_id,
        Some(free_id),
        "0-credit Account must fall back to the Free tool-capable model even when Operator default is paid"
    );

    // 3. Once the Operator grants credits, the Account automatically resumes the paid Operator default.
    let granted = fixture
        .post(
            &format!("/api/host/admin/credits/{}/grant", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({ "amount_micro_usd": 5_000_000, "note": "welcome credits" }),
        )
        .await;
    assert_eq!(granted.status(), StatusCode::OK);

    let catalog_funded = hosting
        .catalog(space_id, owner_subject)
        .await
        .expect("catalog after grant");
    assert!(catalog_funded.funded);
    assert_eq!(
        catalog_funded.default_model_id,
        Some(paid_id),
        "funded Account must use the Operator's configured paid default model"
    );
}

#[tokio::test]
async fn never_funded_free_model_user_gets_deployment_paused_refusal_during_global_pause() {
    use neha::record::{EventKind, RunFinished, RunStatus};
    use neha::surface::{BotCreate, CommandCall, MessageSend};

    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    // 1. Operator publishes a Free (0-credit) tool-capable Deployment Model.
    let created = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "Free Tier Gateway",
                "protocol": "chat_completions",
                "base_url": "https://free-tier.example.test/v1",
                "api_key": "sk-free-tier",
                "discover": false,
                "models": [
                    {
                        "name": "mini-free",
                        "display_name": "Mini Free",
                        "pricing": { "input": 0, "output": 0 },
                        "tools": true,
                        "published": true
                    }
                ]
            }),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);

    // 2. A never-funded ($0 granted) Account creates a Space with no local BYOK Provider.
    let (_member, member_cookie) = fixture.account_cookie("free-paused@example.com", 2).await;
    let space_resp = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({ "name": "Free Paused Space" }),
        )
        .await;
    assert_eq!(space_resp.status(), StatusCode::OK);
    let space_id: Id = space_resp.json::<Value>().await.unwrap()["space"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let server = fixture
        ._running
        .space_server_for_test(space_id)
        .await
        .expect("space open");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("space owner");

    // 3. Operator globally pauses managed Models.
    let paused = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "managed_models_paused": true }),
        )
        .await;
    assert_eq!(paused.status(), StatusCode::OK);

    // 4. Create a Bot that follows the Space default (`model: None`) and send a Message while globally paused.
    let created_bot = execute_test_command(
        &server,
        &owner_local,
        CommandCall::BotCreate(BotCreate {
            name: "PausedFreeBot".to_owned(),
            description: None,
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("bot created");
    let chat_id: Id =
        serde_json::from_value(created_bot["chat"]["id"].clone()).expect("bot chat id");

    let mut events = neha_space::server::test_support::subscribe_events_for_test(&server);
    execute_test_command(
        &server,
        &owner_local,
        CommandCall::MessageSend(MessageSend {
            chat: chat_id,
            text: "Hello while paused".to_owned(),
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
        }),
    )
    .await
    .expect("message queued");
    neha_space::server::test_support::wake_runtime_for_test(&server);

    let expected = neha::billing::QuotaRefusal::DeploymentPaused.message();
    let failed_reason = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if event.kind == EventKind::RunFinished
                        && let Ok(finished) =
                            <RunFinished as serde::Deserialize>::deserialize(&event.data)
                        && finished.status == RunStatus::Failed
                    {
                        return finished.error.unwrap_or_default();
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(err) => panic!("event stream closed before RunFinished(Failed): {err}"),
            }
        }
    })
    .await
    .expect("timed out waiting for RunFinished(Failed)");

    assert_eq!(
        failed_reason, expected,
        "never-funded Free-Model user must receive DeploymentPaused refusal during global pause, not 'no default Model'"
    );
}

#[tokio::test]
async fn catalog_credit_scale_scales_imports_previews_and_opt_in_resync_without_touching_custom_models()
 {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;

    // 1. Default scale is 1,000 credits / $1 (unconfigured).
    let initial = fixture
        .get("/api/host/admin/billing/config", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(initial.status(), StatusCode::OK);
    let initial_body: Value = initial.json().await.unwrap();
    assert_eq!(initial_body["config"]["catalog_credits_per_usd"], 1_000);
    assert_eq!(
        initial_body["config"]["catalog_credits_per_usd_configured"],
        false
    );

    // Pick a bundled catalog vendor that lists a priced chat Model with token
    // pricing (no network: discover=false). A speech-only vendor such as
    // Cartesia is priced by character and has no default chat Model, so it is
    // covered separately below instead of supplying the token-priced sample.
    let catalog_resp = fixture
        .get("/api/host/admin/catalog", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(catalog_resp.status(), StatusCode::OK);
    let vendors = catalog_resp.json::<Value>().await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .clone();
    let vendor_entry = vendors
        .iter()
        .find(|v| {
            v["protocol"].is_string()
                && v["base_url"].is_string()
                && v["priced_model_count"].as_u64().unwrap_or(0) > 0
                && v["default_model"].is_string()
        })
        .expect("bundled catalog lists at least one connectable token-priced vendor");
    let vendor_id = vendor_entry["id"].as_str().unwrap().to_owned();

    // Capture baseline catalog prices at the default 1,000 scale (no network: discover=false).
    let baseline_preview = fixture
        .post(
            "/api/host/admin/providers/preview",
            DOMAIN,
            Some(&root_cookie),
            json!({ "vendor": vendor_id, "discover": false }),
        )
        .await;
    let baseline_status = baseline_preview.status();
    let baseline_body: Value = baseline_preview.json().await.unwrap();
    assert_eq!(baseline_status, StatusCode::OK, "{baseline_body}");
    let baseline_models = baseline_body["models"].as_array().unwrap().clone();
    let sample = baseline_models
        .iter()
        .find(|m| m["pricing"]["input"].as_u64().unwrap_or(0) > 0)
        .expect("catalog vendor lists at least one priced model");
    let sample_name = sample["name"].as_str().unwrap().to_owned();
    let raw_input = sample["pricing"]["input"].as_u64().unwrap();
    let raw_output = sample["pricing"]["output"].as_u64().unwrap();

    // 2. Reject invalid scales (0 and > 100_000).
    for bad in [0_u64, 100_001_u64] {
        let bad_resp = fixture
            .patch(
                "/api/host/admin/billing/config",
                DOMAIN,
                Some(&root_cookie),
                json!({ "catalog_credits_per_usd": bad }),
            )
            .await;
        assert_eq!(
            bad_resp.status(),
            StatusCode::BAD_REQUEST,
            "scale {bad} must be rejected"
        );
    }

    // 3. Configure ¥1 ≈ 100 credits (720 credits / $1).
    let set_720 = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "catalog_credits_per_usd": 720 }),
        )
        .await;
    assert_eq!(set_720.status(), StatusCode::OK);
    let set_720_body: Value = set_720.json().await.unwrap();
    assert_eq!(set_720_body["config"]["catalog_credits_per_usd"], 720);
    assert_eq!(
        set_720_body["config"]["catalog_credits_per_usd_configured"],
        true
    );
    assert!(set_720_body.get("resynced_models").is_none());

    // Cartesia is a priced speech-only catalog vendor: its character price is
    // also converted by the deployment credit scale even though it has no
    // token-priced sample and no default chat Model.
    let cartesia_entry = vendors
        .iter()
        .find(|v| v["id"] == "cartesia")
        .expect("the bundled Cartesia catalog overlay is listed");
    assert_eq!(cartesia_entry["priced_model_count"], 1);
    assert!(cartesia_entry["default_model"].is_null());
    let cartesia_preview = fixture
        .post(
            "/api/host/admin/providers/preview",
            DOMAIN,
            Some(&root_cookie),
            json!({ "vendor": "cartesia", "discover": false }),
        )
        .await;
    assert_eq!(cartesia_preview.status(), StatusCode::OK);
    let cartesia_body: Value = cartesia_preview.json().await.unwrap();
    let cartesia_model = cartesia_body["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"] == "sonic-3.6-2026-08-27")
        .expect("the Cartesia TTS snapshot is previewed");
    assert_eq!(cartesia_model["pricing"]["input"], 0);
    assert_eq!(
        cartesia_model["pricing"]["tts_per_million_chars"].as_u64(),
        Some(neha::usage::scale_micro_usd_to_milli_credits(
            65_000_000, 720
        ))
    );

    // Preview reflects 720 scale immediately.
    let preview_720 = fixture
        .post(
            "/api/host/admin/providers/preview",
            DOMAIN,
            Some(&root_cookie),
            json!({ "vendor": vendor_id, "discover": false }),
        )
        .await;
    assert_eq!(preview_720.status(), StatusCode::OK);
    let preview_720_models = preview_720.json::<Value>().await.unwrap()["models"]
        .as_array()
        .unwrap()
        .clone();
    let scaled_preview = preview_720_models
        .iter()
        .find(|m| m["name"].as_str() == Some(sample_name.as_str()))
        .expect("sample model present in preview");
    assert_eq!(
        scaled_preview["pricing"]["input"].as_u64().unwrap(),
        neha::usage::scale_micro_usd_to_milli_credits(raw_input, 720)
    );
    assert_eq!(
        scaled_preview["pricing"]["output"].as_u64().unwrap(),
        neha::usage::scale_micro_usd_to_milli_credits(raw_output, 720)
    );

    // Connect catalog vendor (discover=false) and verify persisted model prices use 720 scale.
    let added = fixture
        .post(
            "/api/host/admin/providers",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "vendor": vendor_id,
                "api_key": "sk-catalog-test",
                "discover": false,
                "selected_models": [sample_name],
                "publish_all_priced": true
            }),
        )
        .await;
    assert_eq!(added.status(), StatusCode::OK);
    let added_body: Value = added.json().await.unwrap();
    let provider_id = added_body["provider"]["id"].as_str().unwrap().to_owned();
    let imported_model = &added_body["models"][0];
    assert_eq!(
        imported_model["pricing"]["input"].as_u64().unwrap(),
        neha::usage::scale_micro_usd_to_milli_credits(raw_input, 720)
    );
    assert_eq!(
        imported_model["pricing"]["output"].as_u64().unwrap(),
        neha::usage::scale_micro_usd_to_milli_credits(raw_output, 720)
    );

    // Add a second catalog-matched model manually (without explicit pricing) and
    // verify `admin_add_deployment_model` also scales its catalog reference price by 720.
    let second_sample = baseline_models.iter().find(|m| {
        m["name"].as_str() != Some(sample_name.as_str())
            && m["pricing"]["input"].as_u64().unwrap_or(0) > 0
    });
    let mut expected_resynced = 1_u64;
    if let Some(second) = second_sample {
        let second_name = second["name"].as_str().unwrap();
        let second_raw_in = second["pricing"]["input"].as_u64().unwrap();
        let manual_catalog = fixture
            .post(
                &format!("/api/host/admin/providers/{provider_id}/models"),
                DOMAIN,
                Some(&root_cookie),
                json!({
                    "name": second_name,
                    "published": true
                }),
            )
            .await;
        assert_eq!(manual_catalog.status(), StatusCode::OK);
        let manual_body: Value = manual_catalog.json().await.unwrap();
        assert_eq!(
            manual_body["model"]["pricing"]["input"].as_u64().unwrap(),
            neha::usage::scale_micro_usd_to_milli_credits(second_raw_in, 720)
        );
        expected_resynced += 1;
    }

    // Add an uncatalogued custom model with explicit custom Credits pricing.
    let custom_added = fixture
        .post(
            &format!("/api/host/admin/providers/{provider_id}/models"),
            DOMAIN,
            Some(&root_cookie),
            json!({
                "name": "internal-custom-model",
                "pricing": { "input": 555_000, "output": 999_000 },
                "published": true
            }),
        )
        .await;
    assert_eq!(custom_added.status(), StatusCode::OK);

    // 4. Switch scale to 800 WITHOUT resync: existing models stay at 720.
    let set_800 = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "catalog_credits_per_usd": 800 }),
        )
        .await;
    assert_eq!(set_800.status(), StatusCode::OK);
    let models_before = fixture
        .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    let sample_before = models_before["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["name"].as_str() == Some(sample_name.as_str()))
        .unwrap();
    assert_eq!(
        sample_before["pricing"]["input"].as_u64().unwrap(),
        neha::usage::scale_micro_usd_to_milli_credits(raw_input, 720)
    );

    // 5. Explicit opt-in resync updates catalog-matched models to 800 and preserves custom model.
    let resynced = fixture
        .patch(
            "/api/host/admin/billing/config",
            DOMAIN,
            Some(&root_cookie),
            json!({ "catalog_credits_per_usd": 800, "resync_catalog_prices": true }),
        )
        .await;
    assert_eq!(resynced.status(), StatusCode::OK);
    let resynced_body: Value = resynced.json().await.unwrap();
    assert_eq!(
        resynced_body["resynced_models"].as_u64(),
        Some(expected_resynced)
    );

    let models_after = fixture
        .get("/api/host/admin/models", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .unwrap();
    let list = models_after["models"].as_array().unwrap();
    let sample_after = list
        .iter()
        .find(|m| m["name"].as_str() == Some(sample_name.as_str()))
        .unwrap();
    assert_eq!(
        sample_after["pricing"]["input"].as_u64().unwrap(),
        neha::usage::scale_micro_usd_to_milli_credits(raw_input, 800)
    );
    assert_eq!(
        sample_after["pricing"]["output"].as_u64().unwrap(),
        neha::usage::scale_micro_usd_to_milli_credits(raw_output, 800)
    );
    let custom_after = list
        .iter()
        .find(|m| m["name"].as_str() == Some("internal-custom-model"))
        .unwrap();
    assert_eq!(custom_after["pricing"]["input"].as_u64(), Some(555_000));
    assert_eq!(custom_after["pricing"]["output"].as_u64(), Some(999_000));
}
