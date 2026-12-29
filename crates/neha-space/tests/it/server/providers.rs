//! Providers, model discovery, credentials, thinking, and defaults.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_models_update_reaches_every_account() {
    let (_dir, running, invite) = running().await;
    let (mut admin_socket, _token) = admin(&running, &invite).await;
    let added = command(
        &mut admin_socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![
                model_spec("fast", false, true, Vec::new()),
                model_spec("slow", false, true, Vec::new()),
            ],
        ),
    )
    .await;
    let slow: Id = serde_json::from_value(added["models"][1]["id"].clone()).unwrap();

    // A second account opens its Settings: the snapshot holds the
    // Provider but no Model update yet.
    let grace_token = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace_token).await;
    let (cursor, events) = snapshot_events(&mut grace_socket).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::ProviderAdded),
        "the Provider is Space-wide"
    );
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::ProviderModelsUpdated)
    );

    // The Admin moves the default while Grace's Settings is open.
    command(
        &mut admin_socket,
        Id::new(),
        CommandCall::ModelDefault { model: slow },
    )
    .await;

    let update = loop {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_frame(&mut grace_socket, None),
        )
        .await
        .expect("the subscription follows the record");
        match frame {
            ServerFrame::Event { event } if event.kind == EventKind::ProviderModelsUpdated => {
                break event;
            }
            ServerFrame::Event { .. } | ServerFrame::Heartbeat { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    };
    assert_eq!(update.data["default_model"], json!(slow));
    assert!(update.seq > cursor);

    // A subscription opened after the change reads it from the record.
    let mut later = open_socket(&running, &grace_token).await;
    let (_cursor, events) = snapshot_events(&mut later).await;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::ProviderModelsUpdated
                && event.data["default_model"] == json!(slow)
        }),
        "a later subscriber sees the Model update"
    );

    later.close(None).await.unwrap();
    grace_socket.close(None).await.unwrap();
    admin_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_catalog_gates_and_connects_a_known_vendor() {
    // This case asserts the shipped models.dev seed, not the minimal test seed.
    let (_dir, running, invite) = running().await;
    neha_space::test_support::server::use_full_catalog_seed_for_test(&running);
    let mut socket = admin_socket(&running, &invite).await;

    let providers = command(&mut socket, Id::new(), CommandCall::CatalogList).await;
    let providers = providers.as_array().unwrap();
    assert!(providers.len() > 300, "the seed is the whole catalog");
    let openai = providers
        .iter()
        .find(|provider| provider["id"] == "openai")
        .unwrap();
    assert_eq!(openai["selectable"], true);
    assert_eq!(openai["protocol"], "openai_responses");
    let google = providers
        .iter()
        .find(|provider| provider["id"] == "google")
        .unwrap();
    assert_eq!(google["selectable"], false);
    assert!(google["protocol"].is_null());
    // Voice is offered only where connecting the vendor and dictating with it
    // both work: OpenAI's speech entries ship with the seed, and its protocol
    // serves the speech endpoints.
    assert_eq!(
        openai["supports_speech"], true,
        "a connectable vendor with shipped speech Models offers voice"
    );
    // CatalogVendor skips serializing the false value, so an unconnectable
    // vendor carries no `supports_speech` field rather than a literal false.
    assert_ne!(
        google["supports_speech"],
        json!(true),
        "a vendor the Space cannot connect offers no voice"
    );
    for provider in providers {
        if provider["supports_speech"] == json!(true) {
            if provider["id"] == "cartesia" {
                assert_eq!(
                    provider["selectable"],
                    json!(false),
                    "Cartesia is speech-only and connects without a chat default"
                );
            } else {
                assert_eq!(
                    provider["selectable"],
                    json!(true),
                    "offering voice implies the vendor is connectable"
                );
            }
        }
    }
    let templated = providers
        .iter()
        .find(|provider| provider["id"] == "databricks")
        .unwrap();
    assert_eq!(
        templated["selectable"], false,
        "a templated base URL needs an explicit override"
    );
    assert!(templated["api"].is_null());

    let no_tools = providers
        .iter()
        .find(|provider| provider["id"] == "meragpt")
        .unwrap();
    assert_eq!(no_tools["selectable"], false);
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "meragpt".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert!(matches!(error, Err((ErrorCode::InvalidArgument, _))));

    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "databricks".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert!(
        matches!(error, Err((ErrorCode::InvalidArgument, _))),
        "a templated vendor asks for --base-url"
    );

    let connected = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "openai".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert_eq!(connected["protocol"], "openai_responses");
    assert_eq!(connected["base_url"], "https://api.openai.com/v1");
    let models = connected["models"].as_array().unwrap();
    assert!(!models.is_empty());
    assert!(models.iter().all(|model| model["tools"].is_boolean()));

    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(providers[0]["vendor"], "openai");

    let overridden = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "databricks".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: Some("https://example.test/v1".to_owned()),
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert_eq!(overridden["base_url"], "https://example.test/v1");

    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "google".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert!(
        matches!(error, Err((ErrorCode::InvalidArgument, _))),
        "an unsupported vendor is visible but not selectable"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cartesia_catalog_connects_speech_only_without_discovery_or_default() {
    let (_dir, running, invite) = running().await;
    neha_space::test_support::server::use_full_catalog_seed_for_test(&running);
    let mut socket = admin_socket(&running, &invite).await;

    let providers = command(&mut socket, Id::new(), CommandCall::CatalogList).await;
    let providers = providers.as_array().unwrap();
    let cartesia = providers
        .iter()
        .find(|provider| provider["id"] == "cartesia")
        .expect("the Cartesia catalog overlay");
    assert_eq!(cartesia["supports_speech"], true);
    assert_eq!(
        cartesia["selectable"], false,
        "a speech-only catalog vendor is not a chat/default vendor"
    );
    assert_eq!(cartesia["protocol"], "chat_completions");
    assert_eq!(cartesia["api"], "https://api.cartesia.ai");
    assert_eq!(cartesia["model_count"], 1);

    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::CatalogShow {
            vendor: "cartesia".to_owned(),
            protocol: None,
        },
    )
    .await;
    assert_eq!(shown["default_model"], Value::Null);
    let models = shown["models"].as_array().unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0]["name"], "sonic-3.6-2026-08-27");
    assert_eq!(models[0]["speech"], "synthesize");
    assert_eq!(models[0]["tools"], false);
    assert_eq!(models[0]["context_limit"], 4096);
    assert_eq!(models[0]["max_output"], 4096);
    assert_eq!(models[0]["pricing"]["tts_per_million_chars"], 65_000_000);

    // Even when discovery is asked for, Cartesia uses its catalog snapshot and
    // never probes the public root for an OpenAI-style /models listing.
    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: Some("cartesia".to_owned()),
            base_url: String::new(),
            protocol: None,
            api_key: None,
            metadata_vendor: None,
            models: Vec::new(),
            discover: true,
        }),
    )
    .await;
    assert_eq!(preview["vendor"], "cartesia");
    assert_eq!(preview["discovery_mode"], "catalog");
    assert_eq!(preview["base_url"], "https://api.cartesia.ai");
    assert_eq!(preview["default_model"], Value::Null);
    assert_eq!(preview["models"].as_array().unwrap().len(), 1);
    assert_eq!(preview["models"][0]["name"], "sonic-3.6-2026-08-27");
    assert_eq!(preview["models"][0]["speech"], "synthesize");

    let connected = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "cartesia".to_owned(),
            api_key: "sk-cartesia".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: true,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert_eq!(connected["protocol"], "chat_completions");
    assert_eq!(connected["base_url"], "https://api.cartesia.ai");
    assert_eq!(
        connected["default_model"],
        Value::Null,
        "a speech-only vendor has no chat/default Model"
    );
    let connected_models = connected["models"].as_array().unwrap();
    assert_eq!(connected_models.len(), 1);
    assert_eq!(connected_models[0]["name"], "sonic-3.6-2026-08-27");
    assert_eq!(connected_models[0]["tools"], false);
    assert_eq!(
        connected_models[0]["pricing"]["tts_per_million_chars"],
        65_000_000
    );
    let provider: Id = serde_json::from_value(connected["provider"].clone()).unwrap();
    let listed = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let recorded = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["provider"] == json!(provider))
        .expect("the Cartesia Model is recorded");
    assert_eq!(recorded["speech"], "synthesize");

    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "cartesia".to_owned(),
            api_key: "sk-cartesia".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: Some("sonic-3.6-2026-08-27".to_owned()),
            personal: false,
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a speech-only Cartesia Model cannot be the Space default"
    );

    let refreshed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    assert_eq!(refreshed["default_model"], Value::Null);
    assert_eq!(refreshed["models"].as_array().unwrap().len(), 1);
    assert_eq!(refreshed["models"][0]["name"], "sonic-3.6-2026-08-27");
    let listed = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let recorded = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["provider"] == json!(provider))
        .expect("refresh keeps the Cartesia Model");
    assert_eq!(recorded["speech"], "synthesize");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_catalog_refreshes_and_uses_its_cache() {
    let (base, catalog_task) = fake_catalog().await;
    let (_dir, running, invite) = running_with_config(&format!(
        "[catalog]\nurl = \"{base}\"\nrefresh_hours = 24\n"
    ))
    .await;
    let mut socket = admin_socket(&running, &invite).await;

    let status = command(&mut socket, Id::new(), CommandCall::CatalogStatus).await;
    assert_eq!(status["builtin"], true);

    let refreshed = command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    assert_eq!(refreshed["changed"], true);
    assert_eq!(refreshed["status"]["builtin"], false);
    assert_eq!(refreshed["status"]["source"], base);
    assert_eq!(refreshed["status"]["provider_count"], 3);
    assert_eq!(refreshed["status"]["model_count"], 4);
    assert!(refreshed["status"]["etag"].is_string());
    let cache = running.server_home().join("catalog").join("catalog.json");
    assert!(cache.is_file(), "the fetched catalog is cached");

    let second = command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    assert_eq!(second["changed"], false, "the ETag answers 304");

    let providers = command(&mut socket, Id::new(), CommandCall::CatalogList).await;
    let providers = providers.as_array().unwrap();
    let fake = providers.iter().find(|p| p["id"] == "fake").unwrap();
    assert_eq!(fake["selectable"], true);
    assert_eq!(fake["model_count"], 2);
    let unsupported = providers.iter().find(|p| p["id"] == "unsupported").unwrap();
    assert_eq!(unsupported["selectable"], false);

    let connected = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "fake".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert_eq!(connected["protocol"], "chat_completions");
    let models = connected["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    let thinking = models
        .iter()
        .find(|model| model["name"] == "fake-tool")
        .unwrap();
    assert_eq!(thinking["thinks"], true);
    assert_eq!(thinking["tools"], true);
    assert_eq!(
        thinking["thinking"],
        json!({"levels": [
            {"level": "off", "api": null},
            {"level": "low", "api": "low"},
            {"level": "high", "api": "high"},
        ]}),
        "the catalog caps the accepted levels"
    );
    assert_eq!(
        thinking["thinking_levels"],
        json!(["low", "high"]),
        "the record also names the restricted levels an older reader reads"
    );
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let default = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["is_default"] == true)
        .unwrap();
    assert_eq!(
        default["name"], "fake-tool",
        "a vendor defaults to a tool-calling Model"
    );

    socket.close(None).await.unwrap();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn catalog_metadata_is_previewed_inherited_and_overridden() {
    let (base, catalog_task) = fake_catalog().await;
    let (_dir, running, invite) = running_with_config(&format!(
        "[catalog]\nurl = \"{base}\"\nrefresh_hours = 24\n"
    ))
    .await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;

    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::CatalogShow {
            vendor: "fake".to_owned(),
            protocol: None,
        },
    )
    .await;
    assert_eq!(shown["vendor"], "fake");
    assert_eq!(shown["protocol"], "chat_completions");
    let models = shown["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    let tool = models
        .iter()
        .find(|model| model["name"] == "fake-tool")
        .unwrap();
    assert_eq!(tool["context_limit"], 1000);
    assert_eq!(tool["max_output"], 100);
    assert_eq!(tool["display_name"], "Fake Tool");
    assert_eq!(tool["release_date"], "2026-01-01");
    assert_eq!(
        tool["source"],
        json!({"kind": "catalog", "vendor": "fake", "model": "fake-tool"})
    );
    assert!(
        command(&mut socket, Id::new(), CommandCall::ProviderList)
            .await
            .as_array()
            .unwrap()
            .is_empty(),
        "showing a catalog vendor writes nothing"
    );

    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: None,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            protocol: Some(ProviderProtocol::ChatCompletions),
            api_key: None,
            metadata_vendor: Some("fake".to_owned()),
            models: vec![ModelDeclaration {
                name: "fake-tool".to_owned(),
                overrides: ModelOverrides {
                    context_limit: Some(2000),
                    ..ModelOverrides::default()
                },
            }],
            discover: false,
        }),
    )
    .await;
    assert_eq!(preview["models"][0]["context_limit"], 2000);
    assert_eq!(preview["models"][0]["max_output"], 100);
    assert!(
        command(&mut socket, Id::new(), CommandCall::ProviderList)
            .await
            .as_array()
            .unwrap()
            .is_empty(),
        "previewing a custom Provider writes nothing"
    );

    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: vec![
                ModelDeclaration {
                    name: "fake-tool".to_owned(),
                    overrides: ModelOverrides {
                        context_limit: Some(2000),
                        ..ModelOverrides::default()
                    },
                },
                ModelDeclaration {
                    name: "unknown".to_owned(),
                    overrides: ModelOverrides {
                        context_limit: Some(12345),
                        ..ModelOverrides::default()
                    },
                },
            ],
            metadata_vendor: Some("fake".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    let unknown: Id = added["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["name"] == "unknown")
        .map(|candidate| serde_json::from_value(candidate["id"].clone()).unwrap())
        .unwrap();
    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(providers[0]["metadata_vendor"], "fake");
    assert_eq!(providers[0]["discovery_mode"], "named");

    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let inherited = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(inherited["context_limit"], 2000);
    assert_eq!(inherited["max_output"], 100);
    assert_eq!(inherited["display_name"], "Fake Tool");
    assert_eq!(inherited["release_date"], "2026-01-01");
    assert_eq!(inherited["overrides"]["context_limit"], 2000);
    assert_eq!(
        inherited["source"],
        json!({"kind": "catalog", "vendor": "fake", "model": "fake-tool"})
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model,
            overrides: ModelOverrides {
                max_output: Some(50),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let edited = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(edited["context_limit"], 2000);
    assert_eq!(edited["max_output"], 50);

    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model,
            fields: vec![ModelOverrideField::ContextLimit],
        },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let reset = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(reset["context_limit"], 1000, "the catalog value returns");
    assert_eq!(reset["max_output"], 50, "the other override survives");

    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model,
            fields: Vec::new(),
        },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let reset = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(reset["max_output"], 100);
    assert!(reset["overrides"].is_null(), "the overrides are gone");
    assert_eq!(reset["provider"], json!(provider));

    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let fallback = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(unknown))
        .unwrap();
    assert_eq!(fallback["context_limit"], 12345);
    assert_eq!(fallback["source"], json!({"kind": "fallback"}));
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model: unknown,
            fields: vec![ModelOverrideField::ContextLimit],
        },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let fallback = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(unknown))
        .unwrap();
    assert_eq!(
        fallback["context_limit"], 128_000,
        "reset restores the fallback, not the overridden value"
    );
    assert_eq!(fallback["source"], json!({"kind": "fallback"}));

    socket.close(None).await.unwrap();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partial_catalog_limit_falls_through_to_discovery_and_survives_an_edit() {
    use axum::Router;
    use axum::response::IntoResponse;
    use axum::routing::get;

    let catalog_body = json!({
        "fake": {
            "id": "fake",
            "name": "Fake",
            "npm": "@ai-sdk/openai-compatible",
            "api": "http://127.0.0.1:9/v1",
            "env": [],
            "models": {
                "hybrid": {
                    "id": "hybrid",
                    "name": "Hybrid",
                    "tool_call": true,
                    "limit": {"output": 100},
                },
            },
        },
    });
    let catalog = Router::new().route(
        "/api.json",
        get(move || {
            let body = catalog_body.clone();
            async move { axum::Json(body) }
        }),
    );
    let catalog_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let catalog_addr = catalog_listener.local_addr().unwrap();
    let catalog_task = tokio::spawn(async move {
        let _ = axum::serve(catalog_listener, catalog).await;
    });
    let failing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let endpoint = Router::new().route(
        "/v1/models",
        get({
            let failing = failing.clone();
            move || {
                let failing = failing.clone();
                async move {
                    if failing.load(std::sync::atomic::Ordering::SeqCst) {
                        (axum::http::StatusCode::SERVICE_UNAVAILABLE, "down").into_response()
                    } else {
                        axum::Json(json!({"data": [{
                            "id": "hybrid",
                            "context_window": 3456,
                            "max_output_tokens": 100,
                        }]}))
                        .into_response()
                    }
                }
            }
        }),
    );
    let endpoint_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint_addr = endpoint_listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(endpoint_listener, endpoint).await;
    });
    let (_dir, running, invite) = running_with_config(&format!(
        "[catalog]\nurl = \"http://{catalog_addr}/api.json\"\nrefresh_hours = 24\n"
    ))
    .await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;

    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: Vec::new(),
            metadata_vendor: Some("fake".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{endpoint_addr}/v1"),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    assert_eq!(added["models"][0]["context_limit"], 3456);
    assert_eq!(added["models"][0]["max_output"], 100);
    assert_eq!(
        added["models"][0]["field_sources"]["context_limit"],
        "discovered"
    );
    assert_eq!(added["models"][0]["field_sources"]["max_output"], "catalog");
    assert_eq!(
        added["models"][0]["source"],
        json!({"kind": "catalog", "vendor": "fake", "model": "hybrid"})
    );

    failing.store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model,
            overrides: ModelOverrides {
                reads_images: Some(true),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;
    assert!(matches!(refused, Err((ErrorCode::Unavailable, _))));
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let unchanged = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(
        unchanged["context_limit"], 3456,
        "the refused edit wrote nothing"
    );
    failing.store(false, std::sync::atomic::Ordering::SeqCst);

    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model,
            overrides: ModelOverrides {
                reads_images: Some(true),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let edited = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(edited["context_limit"], 3456);
    assert_eq!(edited["max_output"], 100);
    assert_eq!(edited["reads_images"], true);

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_inherits_a_named_catalog_and_keeps_overrides_across_refresh() {
    use axum::Router;
    use axum::routing::get;

    let (catalog_base, catalog_task) = fake_catalog().await;
    let endpoint = Router::new().route(
        "/v1/models",
        get(|| async {
            axum::Json(json!({"data": [
                {
                    "id": "fake-tool",
                    "name": "Endpoint Tool",
                    "context_window": 5000,
                    "max_output_tokens": 500,
                },
                {
                    "id": "new-model",
                    "context_window": 7000,
                    "max_output_tokens": 700,
                },
            ]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });
    let (_dir, running, invite) = running_with_config(&format!(
        "[catalog]\nurl = \"{catalog_base}\"\nrefresh_hours = 24\n"
    ))
    .await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;

    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: None,
            base_url: format!("http://{addr}/v1"),
            protocol: Some(ProviderProtocol::ChatCompletions),
            api_key: Some("sk-test".to_owned()),
            metadata_vendor: Some("fake".to_owned()),
            models: Vec::new(),
            discover: true,
        }),
    )
    .await;
    let preview_models = preview["models"].as_array().unwrap();
    assert_eq!(preview_models.len(), 2);
    assert_eq!(preview_models[0]["context_limit"], 1000);
    assert_eq!(preview_models[0]["max_output"], 100);
    assert_eq!(preview_models[0]["source"]["kind"], "catalog");
    assert_eq!(preview_models[1]["context_limit"], 7000);
    assert_eq!(preview_models[1]["max_output"], 700);
    assert_eq!(preview_models[1]["source"]["kind"], "discovered");
    assert!(
        command(&mut socket, Id::new(), CommandCall::ProviderList)
            .await
            .as_array()
            .unwrap()
            .is_empty(),
        "a discovery preview writes nothing"
    );

    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: Some("fake".to_owned()),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let new_model: Id = added["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["name"] == "new-model")
        .map(|model| serde_json::from_value(model["id"].clone()).unwrap())
        .unwrap();
    assert_eq!(
        added["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["name"] == "fake-tool")
            .unwrap()["context_limit"],
        1000,
        "the named catalog wins over the endpoint"
    );
    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(providers[0]["discovery_mode"], "discover");

    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model: new_model,
            overrides: ModelOverrides {
                context_limit: Some(8000),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let refreshed = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(new_model))
        .unwrap();
    assert_eq!(refreshed["context_limit"], 8000);
    assert_eq!(
        refreshed["source"]["kind"], "discovered",
        "the override keeps the endpoint as the source"
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model: new_model,
            fields: vec![ModelOverrideField::ContextLimit],
        },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let reset = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(new_model))
        .unwrap();
    assert_eq!(reset["context_limit"], 7000);

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_adds_only_the_selected_model_names() {
    use axum::Router;
    use axum::routing::get;

    let endpoint = Router::new().route(
        "/v1/models",
        get(|| async {
            axum::Json(json!({"data": [
                {"id": "m1", "context_window": 1000, "max_output_tokens": 100},
                {"id": "m2", "context_window": 2000, "max_output_tokens": 200},
                {"id": "m3", "context_window": 3000, "max_output_tokens": 300},
            ]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            selected_models: vec!["m2".to_owned()],
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let names: Vec<&str> = added["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["m2"]);
    assert_eq!(added["models"][0]["context_limit"], 2000);
    assert_eq!(added["models"][0]["source"]["kind"], "discovered");

    let unknown = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            selected_models: vec!["missing".to_owned()],
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    assert!(
        matches!(unknown, Err((ErrorCode::InvalidArgument, ref message))
            if message.contains("missing")),
        "{unknown:?}"
    );

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn discovered_speech_only_provider_connects_and_refreshes_without_a_default() {
    use axum::Router;
    use axum::routing::get;

    let endpoint = Router::new().route(
        "/v1/models",
        get(|| async {
            axum::Json(json!({"data": [
                {"id": "custom-stt", "type": "transcription"},
                {"id": "custom-tts", "model_type": "tts"},
            ]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: None,
            base_url: format!("http://{addr}/v1"),
            protocol: Some(ProviderProtocol::ChatCompletions),
            api_key: Some(String::new()),
            metadata_vendor: None,
            models: Vec::new(),
            discover: true,
        }),
    )
    .await;
    let preview_models = preview["models"].as_array().unwrap();
    let preview_role = |name: &str| {
        preview_models
            .iter()
            .find(|model| model["name"] == name)
            .expect("the preview offers the discovered Model")
    };
    assert_eq!(preview_role("custom-stt")["speech"], json!("transcribe"));
    assert_eq!(preview_role("custom-tts")["speech"], json!("synthesize"));
    assert_eq!(preview_role("custom-stt")["tools"], json!(false));

    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    assert_eq!(
        added["default_model"],
        Value::Null,
        "a speech-only Provider connects without a chat/default Model"
    );
    let models = added["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    let listed = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let listed_models = listed.as_array().unwrap();
    let role_of = |name: &str| {
        listed_models
            .iter()
            .find(|model| model["name"] == name)
            .expect("the discovered Model is recorded")
    };
    assert_eq!(role_of("custom-stt")["speech"], json!("transcribe"));
    assert_eq!(role_of("custom-tts")["speech"], json!("synthesize"));
    for model in listed_models {
        assert_eq!(model["tools"], json!(false));
        assert_eq!(
            model["field_sources"]["speech"]["source"],
            json!("discovered")
        );
    }

    let refreshed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    assert_eq!(
        refreshed["default_model"],
        Value::Null,
        "refresh keeps the speech-only Provider without a default"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .all(|model| model["speech"].is_string() && model["tools"] == json!(false)),
        "{listed}"
    );

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_write_waits_for_the_bot_selection_lock() {
    use axum::Router;
    use axum::routing::get;

    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    // A thinking Model is the default and Scout inherits it at `high`.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            declarations: vec![model_spec(
                "thinker",
                true,
                true,
                vec![ThinkingLevel::Low, ThinkingLevel::High],
            )],
            default_model: Some("thinker".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let created_scout = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let scout_id: Id = serde_json::from_value(created_scout["bot"]["id"].clone()).unwrap();

    // The discovery request waits until the test lets it answer.
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let app = {
        let arrived = std::sync::Arc::clone(&arrived);
        let release = std::sync::Arc::clone(&release);
        Router::new().route(
            "/v1/models",
            get(move || {
                let arrived = std::sync::Arc::clone(&arrived);
                let release = std::sync::Arc::clone(&release);
                async move {
                    arrived.notify_one();
                    release.notified().await;
                    axum::Json(json!({"data": [{"id": "plain"}]}))
                }
            }),
        )
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let models_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut provider_socket = open_socket(&running, &token).await;
    let mut added = tokio::spawn(async move {
        try_command(
            &mut provider_socket,
            Id::new(),
            CommandCall::ProviderAdd(ProviderAdd {
                name: None,
                selected_models: Vec::new(),
                enabled_models: Vec::new(),
                declarations: Vec::new(),
                metadata_vendor: None,
                protocol: ProviderProtocol::ChatCompletions,
                base_url: format!("http://{addr}/v1"),
                api_key: "sk-test".to_owned(),
                default_model: None,
                thinking: None,
                vendor: None,
                discover: true,
                personal: false,
            }),
        )
        .await
    });
    arrived.notified().await;

    // A second client changes the Bot while the Provider request waits.
    let mut bot_socket = open_socket(&running, &token).await;
    command(
        &mut bot_socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot: scout_id,
            name: Some("Scout Two".to_owned()),
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;

    // The Provider's check and event take the same lock as that Bot
    // change: with the lock held, the request cannot finish.
    let decisions = running.test_fields().lock_approvals_for_test().await;
    release.notify_one();
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), &mut added)
            .await
            .is_err(),
        "a Provider write waits for the Bot-selection lock"
    );
    drop(decisions);

    // The add then records: the existing default stays where it was, and
    // Scout keeps `high`.
    let (_, added) = added.await.unwrap().expect("the Provider add succeeds");
    assert_eq!(added["models"][0]["name"], json!("plain"));
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let default = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["is_default"] == json!(true))
        .unwrap();
    assert_eq!(
        default["name"],
        json!("thinker"),
        "connecting moved the default"
    );

    bot_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    models_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_add_leaves_a_stranded_bot_to_its_next_request() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            declarations: vec![model_spec(
                "thinker",
                true,
                true,
                vec![ThinkingLevel::Low, ThinkingLevel::High],
            )],
            default_model: Some("thinker".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    // Scout inherits the default and keeps `high`.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let scout_chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // A second Provider's Model becomes the default; Scout keeps `high`, and
    // its next request is refused before a Model call.
    let plain = CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url: "http://127.0.0.1:2/v1".to_owned(),
        api_key: "sk-test".to_owned(),
        declarations: vec![model_spec("plain", false, true, Vec::new())],
        default_model: Some("plain".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    });
    let added = command(&mut socket, Id::new(), plain).await;
    let plain_id: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: plain_id },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let default = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["is_default"] == json!(true))
        .unwrap();
    assert_eq!(default["name"], json!("plain"), "the default moved");
    failed_send(&mut socket, scout_chat, "hello", "cannot think").await;

    // Giving up the level leaves the Bot runnable on the new default.
    let scout: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot: scout,
            name: None,
            reset_model: false,
            reset_thinking: true,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot: scout }).await;
    assert_eq!(shown["bot"]["thinking"], json!(null));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_refresh_leaves_a_changed_model_to_the_next_run() {
    let (url, catalog, catalog_task) =
        mutable_catalog(mutable_catalog_body(Some(&["low", "high"]), true)).await;
    let (_dir, running, invite) =
        running_with_config(&format!("[catalog]\nurl = \"{url}\"\nrefresh_hours = 24\n")).await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    let connected = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "mut".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(connected["provider"].clone()).unwrap();
    let model: Id = connected["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["name"] == json!("m1"))
        .map(|view| serde_json::from_value(view["id"].clone()).unwrap())
        .unwrap();
    let other: Id = connected["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["name"] == json!("m2"))
        .map(|view| serde_json::from_value(view["id"].clone()).unwrap())
        .unwrap();
    // Keep the default on the other Model, so the kept Model's own
    // capability changes are what any refusal is about.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: other },
    )
    .await;

    // Grace owns the Bot that keeps `high`; a refusal must not name it.
    let grace = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;
    let created = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "GraceBot".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: Some(model),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let grace_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let grace_chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // The kept Model comes back with the same name but without `high`.
    *catalog.lock().unwrap() = mutable_catalog_body(Some(&["low"]), true);
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let kept = models
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(model))
        .unwrap();
    assert_eq!(kept["thinking_levels"], json!(["low"]));
    let shown = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::BotShow { bot: grace_bot },
    )
    .await;
    assert_eq!(shown["bot"]["model"], json!(model), "the choice stays");
    assert_eq!(shown["bot"]["model_name"], json!("m1"), "the name stays");
    assert_eq!(shown["bot"]["thinking"], json!("high"));

    // The next request fails before a Model call and says why.
    failed_send(&mut grace_socket, grace_chat, "hello", "thinking level").await;

    // The kept Model comes back unable to call tools.
    *catalog.lock().unwrap() = mutable_catalog_body(Some(&["low", "high"]), false);
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let kept = models
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(model))
        .unwrap();
    assert_eq!(kept["tools"], json!(false));
    failed_send(
        &mut grace_socket,
        grace_chat,
        "hello again",
        "cannot call tools",
    )
    .await;

    // A compatible list keeps the Bot's choice and level in place.
    *catalog.lock().unwrap() = mutable_catalog_body(Some(&["low", "high"]), true);
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let kept = models
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(model))
        .unwrap();
    assert_eq!(kept["tools"], json!(true));
    assert_eq!(kept["thinking_levels"], json!(["low", "high"]));
    let shown = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::BotShow { bot: grace_bot },
    )
    .await;
    assert_eq!(shown["bot"]["model"], json!(model));
    assert_eq!(shown["bot"]["model_name"], json!("m1"));
    assert_eq!(shown["bot"]["thinking"], json!("high"));

    grace_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_refresh_refuses_an_unusable_default_model() {
    let (url, catalog, catalog_task) =
        mutable_catalog(mutable_catalog_body(Some(&["low", "high"]), true)).await;
    let (_dir, running, invite) =
        running_with_config(&format!("[catalog]\nurl = \"{url}\"\nrefresh_hours = 24\n")).await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            name: None,
            vendor: "mut".to_owned(),
            api_key: "sk-test".to_owned(),
            base_url: None,
            protocol: None,
            thinking: None,
            discover: false,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let model: Id = added["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["name"] == json!("m1"))
        .map(|view| serde_json::from_value(view["id"].clone()).unwrap())
        .unwrap();

    // No Bot exists, yet the Space's default Model itself must call tools.
    *catalog.lock().unwrap() = mutable_catalog_body(Some(&["low", "high"]), false);
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "the new default Model cannot call tools, so a Bot cannot use it"),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused refresh records nothing"
    );
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let kept = models
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(model))
        .unwrap();
    assert_eq!(kept["tools"], json!(true), "the record did not change");

    // A compatible list lets it through.
    *catalog.lock().unwrap() = mutable_catalog_body(Some(&["low", "high"]), true);
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let kept = models
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(model))
        .unwrap();
    assert_eq!(kept["tools"], json!(true));

    socket.close(None).await.unwrap();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_discovers_and_refreshes_its_models() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::routing::get;

    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&calls);
    let app = Router::new().route(
        "/v1/models",
        get(move || {
            let seen = std::sync::Arc::clone(&seen);
            async move {
                let names = if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    vec!["m1", "m2"]
                } else {
                    vec!["m1", "m2", "m3"]
                };
                axum::Json(json!({
                    "data": names
                        .into_iter()
                        .map(|name| json!({"id": name}))
                        .collect::<Vec<_>>(),
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let models_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let names: Vec<&str> = added["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["m1", "m2"]);

    let refreshed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = refreshed["models"].as_array().unwrap();
    assert_eq!(models.len(), 3);
    assert_eq!(models[2]["name"], "m3");
    assert_eq!(models[0]["name"], "m1");
    assert_eq!(
        models[0]["id"], added["models"][0]["id"],
        "a still-present Model keeps its identifier"
    );

    // Refreshing a Provider that is not the Space default must not take
    // the default away from the Provider that holds it.
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            format!("http://{addr}/v1"),
            vec![model_spec("other", false, true, Vec::new())],
        ),
    )
    .await;
    let other: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: other },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let default = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["is_default"] == true)
        .unwrap();
    assert_eq!(default["name"], "other");

    socket.close(None).await.unwrap();
    models_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_replaces_a_provider_key_once() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add("http://127.0.0.1:1/v1".to_owned()),
    )
    .await;
    let provider = provider_id(&added);
    assert_eq!(
        running
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .unwrap(),
        "sk-test"
    );

    let command_id = Id::new();
    let update = provider_key_edit(provider, "sk-replaced");
    let first = command(&mut socket, command_id, update.clone()).await;
    assert_eq!(first, json!({"provider": provider, "scope": "space"}));
    assert_eq!(
        running
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .unwrap(),
        "sk-replaced",
        "the new key replaced the old one"
    );

    // Replacing a key changes no Provider or Model.
    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(
        providers,
        json!([{
            "id": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:1/v1",
            "discovery_mode": "named",
            "vendor": null,
            "scope": "space",
        }])
    );
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    assert_eq!(models.as_array().unwrap().len(), 1, "{models}");

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 1000)
        .await
        .unwrap()
        .events;
    let replaced: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::ProviderKeyReplaced)
        .collect();
    assert_eq!(replaced.len(), 1, "the replacement wrote one audit event");
    assert_eq!(replaced[0].data, json!({"provider": provider}));
    assert!(
        matches!(replaced[0].author, Author::User(_)),
        "the Admin authored the audit event"
    );

    // A retry of the same command id answers the recorded result and does not
    // write a second event.
    let again = command(&mut socket, command_id, update).await;
    assert_eq!(again, first);
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 1000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ProviderKeyReplaced)
            .count(),
        1,
        "a replay writes no second event"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_key_and_removal_commands_are_admin_only() {
    let (_dir, running, invite) = running().await;
    let mut admin = admin_socket(&running, &invite).await;
    let added = command(
        &mut admin,
        Id::new(),
        provider_add("http://127.0.0.1:1/v1".to_owned()),
    )
    .await;
    let provider = provider_id(&added);
    let token = add_joined_account(&running, "Grace").await;
    let mut member = open_socket(&running, &token).await;
    // The connection may offer the Member a first Bot before it runs a
    // command; the no-op command settles that append.
    command(&mut member, Id::new(), CommandCall::PreferenceList).await;
    let before = running.test_fields().store.last_seq().await.unwrap();

    let refused = try_command(
        &mut member,
        Id::new(),
        provider_key_edit(provider, "sk-stolen"),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, ref message)) if message.contains("changes a Provider")),
        "{refused:?}"
    );
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::ProviderRemove { provider },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "{refused:?}"
    );

    // A refusal writes neither a record event nor a key.
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused command records nothing"
    );
    assert_eq!(
        running
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .unwrap(),
        "sk-test",
        "a refused command leaves the key alone"
    );
    let providers = command(&mut admin, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(providers.as_array().unwrap().len(), 1, "{providers}");

    // Even for an Admin, key update and removal require a known Provider.
    let unknown = Id::new();
    let refused = try_command(&mut admin, Id::new(), provider_key_edit(unknown, "sk-new")).await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, ref message)) if message == "no such Provider"),
        "{refused:?}"
    );
    let refused = try_command(
        &mut admin,
        Id::new(),
        CommandCall::ProviderRemove { provider: unknown },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, ref message)) if message == "no such Provider"),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "an unknown Provider records nothing"
    );
    assert!(
        running
            .test_fields()
            .secrets
            .provider_key(unknown)
            .await
            .is_err(),
        "an unknown Provider has no key"
    );

    member.close(None).await.unwrap();
    admin.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_removes_a_provider_its_models_and_its_key_once() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    // The first Provider carries the default until the second add moves it
    // away: then only a Bot's own selection could name one of its Models.
    let removed = command(
        &mut socket,
        Id::new(),
        provider_add_two("http://127.0.0.1:1/v1".to_owned()),
    )
    .await;
    let removed_provider = provider_id(&removed);
    let removed_models = model_ids(&removed);
    let kept = command(
        &mut socket,
        Id::new(),
        provider_add("http://127.0.0.1:2/v1".to_owned()),
    )
    .await;
    let kept_provider = provider_id(&kept);
    assert_ne!(removed_provider, kept_provider);

    let command_id = Id::new();
    let remove = CommandCall::ProviderRemove {
        provider: removed_provider,
    };
    let first = command(&mut socket, command_id, remove.clone()).await;
    assert_eq!(first, json!({"provider": removed_provider}));

    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(
        providers,
        json!([{
            "id": kept_provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:2/v1",
            "discovery_mode": "named",
            "vendor": null,
            "scope": "space",
        }]),
        "the removed Provider left the list"
    );
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let models = models.as_array().unwrap();
    assert!(
        models
            .iter()
            .all(|model| model["provider"] != json!(removed_provider)),
        "the removed Provider's Models left the list"
    );
    for model in &removed_models {
        assert!(
            models.iter().all(|listed| listed["id"] != json!(model)),
            "Model {model} is gone"
        );
    }

    // The key leaves with the Provider, and the kept Provider's key stays.
    assert!(
        running
            .test_fields()
            .secrets
            .provider_key(removed_provider)
            .await
            .is_err(),
        "the removed Provider's key cannot be read"
    );
    assert_eq!(
        running
            .test_fields()
            .secrets
            .provider_key(kept_provider)
            .await
            .unwrap(),
        "sk-test",
        "the kept Provider keeps its key"
    );

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 1000)
        .await
        .unwrap()
        .events;
    let removed_events: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::ProviderRemoved)
        .collect();
    assert_eq!(removed_events.len(), 1, "the removal wrote one event");
    assert_eq!(
        removed_events[0].data,
        json!({"provider": removed_provider})
    );

    // A retry answers the recorded result and writes no second event.
    let again = command(&mut socket, command_id, remove).await;
    assert_eq!(again, first);
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 1000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ProviderRemoved)
            .count(),
        1,
        "a replay writes no second event"
    );

    // Reopening the Space replays the removal: the Provider and its Models
    // stay gone.
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(
        providers,
        json!([{
            "id": kept_provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:2/v1",
            "discovery_mode": "named",
            "vendor": null,
            "scope": "space",
        }])
    );
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    assert!(
        models
            .as_array()
            .unwrap()
            .iter()
            .all(|model| model["provider"] == json!(kept_provider)),
        "the replay holds no Model of the removed Provider: {models}"
    );
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_the_provider_of_the_default_model_leaves_no_default() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add("http://127.0.0.1:1/v1".to_owned()),
    )
    .await;
    let provider = provider_id(&added);
    // A Bot that follows the default has no Model of its own to lose.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let removed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRemove { provider },
    )
    .await;
    assert_eq!(removed, json!({"provider": provider}));
    assert!(
        running
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .is_err(),
        "the removed Provider's key is gone"
    );
    assert!(
        command(&mut socket, Id::new(), CommandCall::ProviderList)
            .await
            .as_array()
            .unwrap()
            .is_empty(),
        "no Provider is left"
    );
    assert!(
        command(&mut socket, Id::new(), CommandCall::ModelList)
            .await
            .as_array()
            .unwrap()
            .is_empty(),
        "no Model is left"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["model"], json!(null));

    // The Bot's next request fails before any Model call.
    let result = send(&mut socket, chat, "hello").await;
    assert_eq!(result["status"], "failed");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert!(
        messages[1]["text"]
            .as_str()
            .unwrap()
            .contains("no default Model"),
        "{}",
        messages[1]["text"]
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_provider_a_bot_uses_keeps_its_choice() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_two("http://127.0.0.1:1/v1".to_owned()),
    )
    .await;
    let provider = provider_id(&added);
    let beta = model_ids(&added)[1];
    // A second Provider takes the Space's default, so the first one no longer
    // carries it; the Bot pins a Model of the first.
    command(
        &mut socket,
        Id::new(),
        provider_add("http://127.0.0.1:2/v1".to_owned()),
    )
    .await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: Some(beta),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let removed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRemove { provider },
    )
    .await;
    assert_eq!(removed, json!({"provider": provider}));
    assert!(
        running
            .test_fields()
            .secrets
            .provider_key(provider)
            .await
            .is_err(),
        "the removed Provider's key is gone"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["model"], json!(beta), "the choice stays");
    assert_eq!(shown["bot"]["model_name"], json!("beta"), "the name stays");

    // The next request is refused before any Model call and names the Model.
    let result = send(&mut socket, chat, "hello").await;
    assert_eq!(result["status"], "failed");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages[1]["text"]
            .as_str()
            .unwrap()
            .contains("no longer available"),
        "{}",
        messages[1]["text"]
    );
    assert!(
        messages[1]["text"].as_str().unwrap().contains("beta"),
        "{}",
        messages[1]["text"]
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declared_providers_thinking_mapping_is_checked_and_normalized() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    // A declared mapping is normalized once: the levels come out cheapest
    // first in both the record the write returns and the Model list.
    let added = command(
        &mut socket,
        Id::new(),
        mapped_provider_add(
            ProviderProtocol::ChatCompletions,
            "http://127.0.0.1:1/v1".to_owned(),
            mapped_model(
                "reversed",
                vec![
                    (
                        ThinkingLevel::High,
                        Some(ThinkingApi::Text("high".to_owned())),
                    ),
                    (
                        ThinkingLevel::Low,
                        Some(ThinkingApi::Text("low".to_owned())),
                    ),
                    (ThinkingLevel::Off, None),
                ],
            ),
        ),
    )
    .await;
    assert_eq!(
        thinking_levels_of(&added["models"][0]),
        vec![
            ("off".to_owned(), None),
            ("low".to_owned(), Some("low".to_owned())),
            ("high".to_owned(), Some("high".to_owned())),
        ],
        "the record holds the sorted, checked mapping"
    );
    assert_eq!(
        added["models"][0]["thinking_levels"],
        json!(["low", "high"]),
        "the record names the restricted levels an older reader reads"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let view = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["name"] == "reversed")
        .unwrap();
    assert_eq!(
        thinking_levels_of(view),
        vec![
            ("off".to_owned(), None),
            ("low".to_owned(), Some("low".to_owned())),
            ("high".to_owned(), Some("high".to_owned())),
        ],
        "the Model list shows the same sorted mapping"
    );
    assert_eq!(view["thinking_levels"], json!(["low", "high"]));

    // A mapping that accepts every level records the empty list, which an
    // older reader reads as every level.
    let added = command(
        &mut socket,
        Id::new(),
        mapped_provider_add(
            ProviderProtocol::ChatCompletions,
            "http://127.0.0.1:2/v1".to_owned(),
            mapped_model(
                "every",
                vec![
                    (ThinkingLevel::Off, None),
                    (
                        ThinkingLevel::Minimal,
                        Some(ThinkingApi::Text("minimal".to_owned())),
                    ),
                    (
                        ThinkingLevel::Low,
                        Some(ThinkingApi::Text("low".to_owned())),
                    ),
                    (
                        ThinkingLevel::Medium,
                        Some(ThinkingApi::Text("medium".to_owned())),
                    ),
                    (
                        ThinkingLevel::High,
                        Some(ThinkingApi::Text("high".to_owned())),
                    ),
                    (
                        ThinkingLevel::Max,
                        Some(ThinkingApi::Text("max".to_owned())),
                    ),
                ],
            ),
        ),
    )
    .await;
    assert_eq!(
        added["models"][0]["thinking_levels"],
        json!([]),
        "a full mapping leaves the older reader's list empty"
    );

    // A declared value the protocol cannot send is refused before anything is
    // recorded.
    let before = running.test_fields().store.last_seq().await.unwrap();
    for (protocol, api, expected) in [
        (
            ProviderProtocol::ChatCompletions,
            ThinkingApi::Tokens(2048),
            "effort value, not a token budget",
        ),
        (
            ProviderProtocol::AnthropicMessages,
            ThinkingApi::Text("high".to_owned()),
            "token budget, not a text",
        ),
        (
            ProviderProtocol::AnthropicMessages,
            ThinkingApi::Tokens(1023),
            "at least 1024",
        ),
    ] {
        let refused = try_command(
            &mut socket,
            Id::new(),
            mapped_provider_add(
                protocol,
                "http://127.0.0.1:3/v1".to_owned(),
                mapped_model(
                    "refused",
                    vec![(ThinkingLevel::Off, None), (ThinkingLevel::High, Some(api))],
                ),
            ),
        )
        .await;
        assert!(
            matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                    if message.contains(expected)),
            "{refused:?}"
        );
        assert_eq!(
            running.test_fields().store.last_seq().await.unwrap(),
            before,
            "a refused declaration records nothing"
        );
    }

    // A token budget Anthropic Messages can send is accepted as declared.
    let added = command(
        &mut socket,
        Id::new(),
        mapped_provider_add(
            ProviderProtocol::AnthropicMessages,
            "http://127.0.0.1:4/v1".to_owned(),
            mapped_model(
                "budget",
                vec![
                    (ThinkingLevel::Off, None),
                    (ThinkingLevel::High, Some(ThinkingApi::Tokens(2048))),
                ],
            ),
        ),
    )
    .await;
    assert_eq!(
        thinking_levels_of(&added["models"][0]),
        vec![
            ("off".to_owned(), None),
            ("high".to_owned(), Some("2048".to_owned())),
        ]
    );

    // A declared blank value sends nothing, exactly as an empty CLI value
    // does; whitespace is blank too.
    let added = command(
        &mut socket,
        Id::new(),
        mapped_provider_add(
            ProviderProtocol::ChatCompletions,
            "http://127.0.0.1:5/v1".to_owned(),
            mapped_model(
                "blank",
                vec![
                    (ThinkingLevel::Off, None),
                    (
                        ThinkingLevel::Low,
                        Some(ThinkingApi::Text("   ".to_owned())),
                    ),
                    (ThinkingLevel::High, Some(ThinkingApi::Text(String::new()))),
                ],
            ),
        ),
    )
    .await;
    assert_eq!(
        thinking_levels_of(&added["models"][0]),
        vec![
            ("off".to_owned(), None),
            ("low".to_owned(), None),
            ("high".to_owned(), None),
        ],
        "a blank value is null rather than an empty effort string"
    );

    // A blank value on `off` is the same no-value case, so a declaration may
    // carry it; a non-empty one is still refused.
    let added = command(
        &mut socket,
        Id::new(),
        mapped_provider_add(
            ProviderProtocol::ChatCompletions,
            "http://127.0.0.1:6/v1".to_owned(),
            mapped_model(
                "blank-off",
                vec![
                    (ThinkingLevel::Off, Some(ThinkingApi::Text(String::new()))),
                    (
                        ThinkingLevel::High,
                        Some(ThinkingApi::Text("xhigh".to_owned())),
                    ),
                ],
            ),
        ),
    )
    .await;
    assert_eq!(
        thinking_levels_of(&added["models"][0]),
        vec![
            ("off".to_owned(), None),
            ("high".to_owned(), Some("xhigh".to_owned())),
        ],
        "off accepts a blank value as no value"
    );
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        mapped_provider_add(
            ProviderProtocol::ChatCompletions,
            "http://127.0.0.1:7/v1".to_owned(),
            mapped_model(
                "value-off",
                vec![
                    (
                        ThinkingLevel::Off,
                        Some(ThinkingApi::Text("none".to_owned())),
                    ),
                    (ThinkingLevel::High, None),
                ],
            ),
        ),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("carries no API value")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused declaration records nothing"
    );

    // A declaration that names legacy levels materializes the protocol's
    // defaults for exactly those levels, sorted cheapest first.
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:8/v1".to_owned(),
            vec![model_spec(
                "legacy",
                true,
                true,
                vec![ThinkingLevel::High, ThinkingLevel::Low],
            )],
        ),
    )
    .await;
    assert_eq!(
        thinking_levels_of(&added["models"][0]),
        vec![
            ("low".to_owned(), Some("low".to_owned())),
            ("high".to_owned(), Some("high".to_owned())),
        ],
        "the legacy list is materialized and sorted"
    );
    assert_eq!(
        added["models"][0]["thinking_levels"],
        json!(["low", "high"])
    );

    // A legacy list that names only `off` declares no thinking Model: it is
    // refused like an all-Off mapping, and nothing is recorded.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:9/v1".to_owned(),
            vec![model_spec("offonly", true, true, vec![ThinkingLevel::Off])],
        ),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("level other than off")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused declaration records nothing"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_provider_record_replays_its_five_levels() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let provider = Id::new();
    let (restricted, every, plain) = (Id::new(), Id::new(), Id::new());
    let legacy_model = |id: Id, name: &str, thinks: bool, levels: Value| {
        json!({
            "id": id,
            "name": name,
            "context_limit": 1000,
            "max_output": 100,
            "reads_images": false,
            "thinks": thinks,
            "thinking_levels": levels,
        })
    };
    let store = Store::open(&home).await.unwrap();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        // Both replay arms read records written before Models carried a
        // thinking mapping.
        EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(user),
            json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:1/v1",
                "models": [
                    legacy_model(restricted, "restricted", true, json!(["low", "high"])),
                    legacy_model(plain, "plain", false, json!([])),
                ],
                "default_model": restricted,
            }),
        ),
        EventDraft::new(
            EventKind::ProviderModelsUpdated,
            Author::User(user),
            json!({
                "provider": provider,
                "models": [
                    legacy_model(restricted, "restricted", true, json!(["low", "high"])),
                    legacy_model(every, "every", true, json!([])),
                    legacy_model(plain, "plain", false, json!([])),
                ],
            }),
        ),
    ];
    store
        .append(AppendRequest::new(Id::new(), "legacy record", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    running
        .test_fields()
        .secrets
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    let token = sign_in(&running, "Ada").await;
    let mut socket = open_socket(&running, &token).await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let view = |id: Id| {
        models
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["id"] == json!(id))
            .unwrap()
            .clone()
    };
    let restricted_view = view(restricted);
    assert_eq!(
        thinking_levels_of(&restricted_view),
        vec![
            ("low".to_owned(), Some("low".to_owned())),
            ("high".to_owned(), Some("high".to_owned())),
        ],
        "a restricted legacy list means exactly those levels and values"
    );
    assert_eq!(restricted_view["thinking_levels"], json!(["low", "high"]));
    let every_view = view(every);
    assert_eq!(
        thinking_levels_of(&every_view),
        vec![
            ("minimal".to_owned(), Some("minimal".to_owned())),
            ("low".to_owned(), Some("low".to_owned())),
            ("medium".to_owned(), Some("medium".to_owned())),
            ("high".to_owned(), Some("high".to_owned())),
            ("max".to_owned(), Some("max".to_owned())),
        ],
        "an empty list means the five levels of its time, never off"
    );
    assert_eq!(
        every_view["thinking_levels"],
        json!([]),
        "the older reader's list stays empty"
    );
    let plain_view = view(plain);
    assert_eq!(plain_view["thinking"], json!(null));
    assert_eq!(plain_view["thinks"], json!(false));

    // The replayed level set is what a Bot may choose: the five old levels
    // work, off is refused because the record never named it.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::Off),
            model: Some(every),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support that thinking level")),
        "{refused:?}"
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::Max),
            model: Some(every),
            picture: None,

            instructions: None,
        }),
    )
    .await;

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_custom_model_keeps_its_values_when_refresh_discovers_it() {
    use axum::Router;
    use axum::routing::get;
    use neha::record::EventKind;

    let app = Router::new().route(
        "/v1/models",
        get(|| async { axum::Json(json!({"data": [{"id": "legacy"}]})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let provider = Id::new();
    let model = Id::new();
    let store = Store::open(&home).await.unwrap();
    store
        .append(AppendRequest::new(
            Id::new(),
            "legacy custom record",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(user),
                    json!({
                        "provider": provider,
                        "protocol": "chat_completions",
                        "base_url": format!("http://{addr}/v1"),
                        "models": [{
                            "id": model,
                            "name": "legacy",
                            "context_limit": 1000,
                            "max_output": 100,
                            "reads_images": true,
                            "thinks": true,
                            "thinking_levels": ["low", "high"],
                        }],
                        "default_model": model,
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    running
        .test_fields()
        .secrets
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    let token = sign_in(&running, "Ada").await;
    let mut socket = open_socket(&running, &token).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let refreshed = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(refreshed["context_limit"], 1000);
    assert_eq!(refreshed["max_output"], 100);
    assert_eq!(refreshed["reads_images"], true);
    assert_eq!(refreshed["thinks"], true);
    assert_eq!(refreshed["tools"], true);
    assert_eq!(
        thinking_levels_of(refreshed),
        vec![
            ("low".to_owned(), Some("low".to_owned())),
            ("high".to_owned(), Some("high".to_owned())),
        ]
    );
    assert_eq!(refreshed["source"], json!({"kind": "legacy"}));

    // A single-field reset on a pristine legacy record restores only that
    // field; its other recorded capabilities stay.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model,
            fields: vec![ModelOverrideField::ReadsImages],
        },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let reset = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(reset["reads_images"], false);
    assert_eq!(reset["field_sources"]["reads_images"], "fallback");
    assert_eq!(reset["context_limit"], 1000, "other fields stay legacy");
    assert_eq!(reset["tools"], true);
    assert_eq!(reset["thinks"], true);

    // With a different override still present, resetting the untouched
    // context keeps its recorded value rather than the whole-model fallback.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model,
            overrides: ModelOverrides {
                reads_images: Some(true),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model,
            fields: vec![ModelOverrideField::ContextLimit],
        },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let reset = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(reset["context_limit"], 128_000);
    assert_eq!(reset["field_sources"]["context_limit"], "fallback");
    assert_eq!(reset["reads_images"], true, "the other override survives");
    assert_eq!(reset["field_sources"]["reads_images"], "custom");
    assert_eq!(reset["thinks"], true);

    socket.close(None).await.unwrap();
    endpoint.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_sets_a_manual_models_thinking_values() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = protocol_provider(
        ProviderProtocol::ChatCompletions,
        vec![chat_text_reply("done")],
    )
    .await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            base,
            vec![
                model_spec("fast", false, true, Vec::new()),
                model_spec(
                    "thinker",
                    true,
                    true,
                    vec![ThinkingLevel::Low, ThinkingLevel::High],
                ),
            ],
        ),
    )
    .await;
    let thinker: Id = serde_json::from_value(
        added["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["name"] == "thinker")
            .unwrap()["id"]
            .clone(),
    )
    .unwrap();

    // A declaration that names legacy levels materializes its mapping from
    // the protocol's default values, restricted to exactly those levels.
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let view = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(thinker))
        .unwrap();
    assert_eq!(
        thinking_levels_of(view),
        vec![
            ("low".to_owned(), Some("low".to_owned())),
            ("high".to_owned(), Some("high".to_owned()))
        ]
    );

    let updated = command(
        &mut socket,
        Id::new(),
        model_thinking_set(
            thinker,
            vec![
                (ThinkingLevel::Off, Some(ThinkingApi::Text(String::new()))),
                (
                    ThinkingLevel::High,
                    Some(ThinkingApi::Text("xhigh".to_owned())),
                ),
                (ThinkingLevel::Medium, None),
            ],
        ),
    )
    .await;
    let view = updated["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(thinker))
        .unwrap();
    assert_eq!(
        thinking_levels_of(view),
        vec![
            ("off".to_owned(), None),
            ("medium".to_owned(), None),
            ("high".to_owned(), Some("xhigh".to_owned()))
        ],
        "the answer carries the Provider's updated Models"
    );

    // The Bot's level is one the edited mapping accepts, and the Provider
    // receives the mapped value rather than the level's name.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::Low),
            model: Some(thinker),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support that thinking level")),
        "{refused:?}"
    );
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: Some(thinker),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    send(&mut socket, chat, "hello").await;
    for _ in 0..500 {
        if !recorded.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let body = recorded.lock().unwrap().pop().unwrap();
    assert_eq!(body["model"], "thinker");
    assert_eq!(
        body["reasoning_effort"], "xhigh",
        "the mapped value is what the Provider API receives"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_change_answers_with_its_models_name() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![
                model_spec("alpha", false, true, Vec::new()),
                model_spec("beta", false, true, Vec::new()),
            ],
        ),
    )
    .await;
    let model_of = |name: &str| -> Id {
        serde_json::from_value(
            added["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|model| model["name"] == name)
                .unwrap()["id"]
                .clone(),
        )
        .unwrap()
    };
    let (alpha, beta) = (model_of("alpha"), model_of("beta"));
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: Some(alpha),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    assert_eq!(created["bot"]["model_name"], json!("alpha"));

    // A change answers with the new name; a reset answers without one.
    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: Some(beta),
            thinking: None,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    assert_eq!(updated["model_name"], json!("beta"));
    let reset = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model: true,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    assert!(
        reset.get("model_name").is_none(),
        "the reset keeps no name: {reset}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thinking_edit_refuses_bad_levels_and_leaves_a_stranded_bot() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![
                model_spec("fast", false, true, Vec::new()),
                model_spec(
                    "thinker",
                    true,
                    true,
                    vec![ThinkingLevel::Low, ThinkingLevel::High],
                ),
            ],
        ),
    )
    .await;
    let model_of = |name: &str| -> Id {
        serde_json::from_value(
            added["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|model| model["name"] == name)
                .unwrap()["id"]
                .clone(),
        )
        .unwrap()
    };
    let (thinker, fast) = (model_of("thinker"), model_of("fast"));
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: Some(thinker),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let before = running.test_fields().store.last_seq().await.unwrap();
    let edit = |model: Id, levels: Vec<(ThinkingLevel, Option<ThinkingApi>)>| {
        model_thinking_set(model, levels)
    };
    for (levels, expected) in [
        (
            vec![
                (ThinkingLevel::High, Some(ThinkingApi::Text("a".to_owned()))),
                (ThinkingLevel::High, Some(ThinkingApi::Text("b".to_owned()))),
            ],
            "twice",
        ),
        (
            vec![(
                ThinkingLevel::Off,
                Some(ThinkingApi::Text("none".to_owned())),
            )],
            "carries no API value",
        ),
        (vec![(ThinkingLevel::Off, None)], "level other than off"),
    ] {
        let refused = try_command(&mut socket, Id::new(), edit(thinker, levels)).await;
        assert!(
            matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                    if message.contains(expected)),
            "{refused:?}"
        );
        assert_eq!(
            running.test_fields().store.last_seq().await.unwrap(),
            before,
            "a refused edit records nothing"
        );
    }
    assert!(
        matches!(
            try_command(&mut socket, Id::new(), edit(thinker, Vec::new())).await,
            Err((ErrorCode::InvalidArgument, _))
        ),
        "a mapping with no level is refused"
    );

    // The edit lands even though Scout keeps `high`: a Model edit counts no
    // Bots, and the Bot's next run is where the mismatch surfaces.
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let scout: Id = serde_json::from_value(
        bots.as_array()
            .unwrap()
            .iter()
            .find(|bot| bot["name"] == "Scout")
            .expect("the test's Bot is listed")["id"]
            .clone(),
    )
    .unwrap();
    let updated = command(
        &mut socket,
        Id::new(),
        edit(
            thinker,
            vec![
                (ThinkingLevel::Off, None),
                (
                    ThinkingLevel::Low,
                    Some(ThinkingApi::Text("low".to_owned())),
                ),
            ],
        ),
    )
    .await;
    let view = updated["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(thinker))
        .unwrap();
    assert_eq!(
        thinking_levels_of(view),
        vec![
            ("off".to_owned(), None),
            ("low".to_owned(), Some("low".to_owned()))
        ]
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot: scout }).await;
    assert_eq!(shown["bot"]["thinking"], json!("high"));
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot: scout,
            name: None,
            reset_model: false,
            reset_thinking: true,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let reset = command(
        &mut socket,
        Id::new(),
        CommandCall::ModelSet(ModelSet {
            model: thinker,
            overrides: ModelOverrides {
                thinking: Some(ThinkingOverride::Mapping(Thinking::defaults(
                    ProviderProtocol::ChatCompletions,
                ))),
                ..ModelOverrides::default()
            },
        }),
    )
    .await;
    let view = reset["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(thinker))
        .unwrap();
    assert_eq!(
        view["thinking"],
        json!({"levels": [
            {"level": "off", "api": null},
            {"level": "minimal", "api": "minimal"},
            {"level": "low", "api": "low"},
            {"level": "medium", "api": "medium"},
            {"level": "high", "api": "high"},
            {"level": "max", "api": "max"},
        ]}),
        "a reset restores the protocol's default values"
    );
    // A Model that never had a mapping stays a nonthinking Model.
    let reset = command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model: fast,
            fields: vec![ModelOverrideField::Thinking],
        },
    )
    .await;
    let view = reset["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["id"] == json!(fast))
        .unwrap();
    assert_eq!(view["thinking"], json!(null));
    assert_eq!(view["thinks"], json!(false));

    // Only an Admin changes a Model's values.
    let grace = sign_in(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;
    let refused = try_command(
        &mut grace_socket,
        Id::new(),
        edit(thinker, vec![(ThinkingLevel::Off, None)]),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "{refused:?}"
    );
    grace_socket.close(None).await.unwrap();

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_catalog_vendors_thinking_values_can_be_overridden_and_reset() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::OpenAiResponses,
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: Some("openai".to_owned()),
            discover: false,
            personal: false,
        }),
    )
    .await;
    let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    let original = added["models"][0]["thinking"].clone();

    command(
        &mut socket,
        Id::new(),
        model_thinking_set(
            model,
            vec![
                (ThinkingLevel::Off, None),
                (
                    ThinkingLevel::High,
                    Some(ThinkingApi::Text("high".to_owned())),
                ),
            ],
        ),
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let edited = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(
        edited["thinking"],
        json!({"levels": [
            {"level": "off", "api": null},
            {"level": "high", "api": "high"},
        ]})
    );
    assert_eq!(
        edited["overrides"]["thinking"],
        json!({"mode": "mapping", "levels": [
            {"level": "off", "api": null},
            {"level": "high", "api": "high"},
        ]}),
        "the catalog Model records the Admin's override"
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelReset {
            model,
            fields: vec![ModelOverrideField::Thinking],
        },
    )
    .await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let reset = models
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == json!(model))
        .unwrap();
    assert_eq!(reset["thinking"], original, "reset returns to the catalog");
    assert!(
        reset["overrides"]["thinking"].is_null(),
        "the override is gone"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_refresh_keeps_an_admins_thinking_values() {
    use axum::Router;
    use axum::routing::get;

    let app = Router::new().route(
        "/v1/models",
        get(|| async { axum::Json(json!({"data": [{"id": "m1"}, {"id": "m2"}]})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let models_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let m1: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        model_thinking_set(
            m1,
            vec![
                (ThinkingLevel::Off, None),
                (
                    ThinkingLevel::High,
                    Some(ThinkingApi::Text("xhigh".to_owned())),
                ),
            ],
        ),
    )
    .await;

    let refreshed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let view = refreshed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["name"] == "m1")
        .unwrap();
    assert_eq!(view["id"], json!(m1), "a kept Model keeps its identifier");
    assert_eq!(
        thinking_levels_of(view),
        vec![
            ("off".to_owned(), None),
            ("high".to_owned(), Some("xhigh".to_owned()))
        ],
        "a manual Provider's refresh keeps the Admin's mapping"
    );
    let m2 = refreshed["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["name"] == "m2")
        .unwrap();
    assert_eq!(m2["thinking"], json!(null), "a new Model starts plain");

    socket.close(None).await.unwrap();
    models_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_change_waits_for_the_refresh_it_races() {
    use axum::Router;
    use axum::routing::get;

    // The models endpoint answers only when the test releases it, so a
    // refresh is provably in flight while the default changes.
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = {
        let arrived = std::sync::Arc::clone(&arrived);
        let release = std::sync::Arc::clone(&release);
        let requests = std::sync::Arc::clone(&requests);
        Router::new().route(
            "/v1/models",
            get(move || {
                let arrived = std::sync::Arc::clone(&arrived);
                let release = std::sync::Arc::clone(&release);
                let requests = std::sync::Arc::clone(&requests);
                async move {
                    // The add's discovery answers at once; the refresh's
                    // discovery holds until the test releases it.
                    if requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
                        arrived.notify_one();
                        release.notified().await;
                    }
                    axum::Json(json!({
                        "data": [{"id": "fast"}, {"id": "slow"}],
                    }))
                }
            }),
        )
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let models_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".to_owned(),
            default_model: Some("fast".to_owned()),
            thinking: None,
            vendor: None,
            discover: true,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let model_id = |name: &str| -> Id {
        serde_json::from_value(
            added["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|model| model["name"] == json!(name))
                .unwrap()["id"]
                .clone(),
        )
        .unwrap()
    };
    let (fast, slow) = (model_id("fast"), model_id("slow"));

    let mut refresh_socket = open_socket(&running, &token).await;
    let refresh = tokio::spawn(async move {
        try_command(
            &mut refresh_socket,
            Id::new(),
            CommandCall::ProviderRefresh { provider },
        )
        .await
    });
    arrived.notified().await;

    let mut default_socket = open_socket(&running, &token).await;
    let mut default_change = tokio::spawn(async move {
        try_command(
            &mut default_socket,
            Id::new(),
            CommandCall::ModelDefault { model: slow },
        )
        .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), &mut default_change)
            .await
            .is_err(),
        "a default change must wait for the refresh that is writing the Provider"
    );

    release.notify_one();
    refresh.await.unwrap().expect("the refresh succeeds");
    let changed = default_change
        .await
        .unwrap()
        .expect("the default change succeeds");
    assert_eq!(changed.1["default_model"], json!(slow));

    // The record's order is the refresh, then the default: the refresh
    // kept the default it read and the later change moved it.
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let updates: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::ProviderModelsUpdated)
        .collect();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].data["default_model"], json!(fast));
    assert_eq!(updates[1].data["default_model"], json!(slow));
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let defaults: Vec<&Value> = models
        .as_array()
        .unwrap()
        .iter()
        .filter(|model| model["is_default"] == json!(true))
        .collect();
    assert_eq!(defaults.len(), 1, "one default stays");
    assert_eq!(defaults[0]["name"], "slow");

    socket.close(None).await.unwrap();
    models_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_without_discovery_is_declared_manually() {
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;

    let app = Router::new().route(
        "/v1/models",
        get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "no list") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            personal: false,
        }),
    )
    .await;
    let Err((code, message)) = error else {
        panic!("a failed discovery must fail");
    };
    assert_eq!(code, ErrorCode::InvalidArgument);
    assert!(
        message.contains("Model list"),
        "a failed discovery states what could not be read, without CLI flags: {message}"
    );
    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert!(providers.as_array().unwrap().is_empty());

    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            format!("http://{addr}/v1"),
            vec![model_spec("manual", false, true, Vec::new())],
        ),
    )
    .await;
    assert_eq!(added["models"][0]["name"], "manual");

    socket.close(None).await.unwrap();
    task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_responses_provider_refreshes_its_discovered_models() {
    use axum::Router;
    use axum::routing::get;

    let app = Router::new().route(
        "/v1/models",
        get(|| async {
            axum::Json(json!({
                "data": [{"id": "one"}, {"id": "two"}],
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::OpenAiResponses,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: true,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let refreshed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    let names: Vec<&str> = refreshed["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["one", "two"]);

    socket.close(None).await.unwrap();
    task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_uses_the_model_and_thinking_its_owner_chose() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = protocol_provider(
        ProviderProtocol::ChatCompletions,
        vec![chat_text_reply("done"), chat_text_reply("done again")],
    )
    .await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            base,
            vec![
                model_spec("fast", false, true, Vec::new()),
                model_spec(
                    "thinker",
                    true,
                    true,
                    vec![ThinkingLevel::Low, ThinkingLevel::High],
                ),
                model_spec("plain", false, false, Vec::new()),
            ],
        ),
    )
    .await;
    let models = added["models"].as_array().unwrap();
    let thinker: Id = serde_json::from_value(
        models
            .iter()
            .find(|model| model["name"] == "thinker")
            .unwrap()["id"]
            .clone(),
    )
    .unwrap();
    let plain: Id = serde_json::from_value(
        models
            .iter()
            .find(|model| model["name"] == "plain")
            .unwrap()["id"]
            .clone(),
    )
    .unwrap();

    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: Some(thinker),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot_id: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    assert_eq!(bot["bot"]["model"], json!(thinker));
    send(&mut socket, chat, "hello").await;
    for _ in 0..500 {
        if !recorded.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let body = recorded.lock().unwrap().pop().unwrap();
    assert_eq!(body["model"], "thinker");
    assert_eq!(body["reasoning_effort"], "high");

    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot: bot_id }).await;
    assert_eq!(shown["bot"]["model"], json!(thinker));
    assert_eq!(shown["bot"]["thinking"], "high");

    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot: bot_id,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: Some(ThinkingLevel::Low),
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    assert_eq!(updated["thinking"], "low");
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot: bot_id,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: Some(ThinkingLevel::Minimal),
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    assert!(
        matches!(error, Err((ErrorCode::InvalidArgument, _))),
        "a level the Model does not offer is refused"
    );

    let default_bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Default".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let default_chat: Id = serde_json::from_value(default_bot["chat"]["id"].clone()).unwrap();
    send(&mut socket, default_chat, "hello").await;
    for _ in 0..500 {
        if !recorded.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let body = recorded.lock().unwrap().pop().unwrap();
    assert_eq!(body["model"], "fast");
    assert!(
        body.get("reasoning_effort").is_none(),
        "the default Model cannot think"
    );

    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Plain".to_owned(),
            computer: None,
            thinking: None,
            model: Some(plain),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    assert!(
        matches!(error, Err((ErrorCode::InvalidArgument, _))),
        "a Model without tools is never chosen for a Bot"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_model_change_is_left_to_the_next_request() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            declarations: vec![
                model_spec(
                    "thinker",
                    true,
                    true,
                    vec![ThinkingLevel::Low, ThinkingLevel::High],
                ),
                model_spec("slow", false, true, Vec::new()),
                model_spec("narrow", true, true, vec![ThinkingLevel::Low]),
            ],
            default_model: Some("thinker".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let model = |name: &str| -> Id {
        added["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["name"] == json!(name))
            .map(|model| serde_json::from_value(model["id"].clone()).unwrap())
            .unwrap()
    };
    let (thinker, slow, narrow) = (model("thinker"), model("slow"), model("narrow"));

    // Scout inherits the Space default and keeps `high`.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let scout: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let scout_chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    // Runner has its own Model; it never inherits the default.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Runner".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: Some(thinker),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let runner: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // A Model that cannot think moves the default; Scout's next request is
    // refused before a Model call and says why.
    let changed = command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: slow },
    )
    .await;
    assert_eq!(changed["default_model"], json!(slow));
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot: scout }).await;
    assert_eq!(shown["bot"]["model"], json!(null));
    assert_eq!(shown["bot"]["thinking"], json!("high"));
    failed_send(&mut socket, scout_chat, "hello", "cannot think").await;

    // A Model that thinks at another level moves it too.
    let changed = command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: narrow },
    )
    .await;
    assert_eq!(changed["default_model"], json!(narrow));
    failed_send(&mut socket, scout_chat, "hello again", "thinking level").await;

    // Runner keeps its own Model and level through both changes.
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot: runner }).await;
    assert_eq!(shown["bot"]["model"], json!(thinker));
    assert_eq!(shown["bot"]["model_name"], json!("thinker"));
    assert_eq!(shown["bot"]["thinking"], json!("high"));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_resets_its_model_and_thinking() {
    let (dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![
                model_spec(
                    "thinker",
                    true,
                    true,
                    vec![ThinkingLevel::Low, ThinkingLevel::High],
                ),
                model_spec("fast", false, true, Vec::new()),
            ],
        ),
    )
    .await;
    let thinker: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    // The Space's default Model must accept the level the Bot keeps, or a
    // reset would leave a combination its next run cannot start with.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: thinker },
    )
    .await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::Low),
            model: Some(thinker),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let update = |reset_model: bool,
                  reset_thinking: bool,
                  model: Option<Id>,
                  thinking: Option<ThinkingLevel>| {
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model,
            reset_thinking,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model,
            thinking,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        })
    };

    // A reset and a choice in one request is refused before any record.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        update(true, false, Some(thinker), None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("resets or chooses its Model")),
        "{refused:?}"
    );
    let refused = try_command(
        &mut socket,
        Id::new(),
        update(false, true, None, Some(ThinkingLevel::Low)),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("resets or chooses its thinking level")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    // Resetting one choice leaves the other.
    let reset_model = command(&mut socket, Id::new(), update(true, false, None, None)).await;
    assert_eq!(reset_model["model"], json!(null));
    assert_eq!(reset_model["thinking"], json!("low"));

    let reset_thinking = command(&mut socket, Id::new(), update(false, true, None, None)).await;
    assert_eq!(reset_thinking["thinking"], json!(null));

    // The record holds the reset flags, not a quiet change of another
    // field.
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let updates: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::BotUpdated)
        .collect();
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].data, json!({"bot": bot, "reset_model": true}));
    assert_eq!(updates[1].data, json!({"bot": bot, "reset_thinking": true}));

    // A restart replays both resets.
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(
        shown["bot"]["model"],
        json!(null),
        "the Model reset replays"
    );
    assert_eq!(
        shown["bot"]["thinking"],
        json!(null),
        "the level reset replays"
    );
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_reset_checks_the_inherited_model_can_call_tools() {
    let (dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Pawn", None)).await;
    let owner: Id = serde_json::from_value(created["bot"]["owner"].clone()).unwrap();

    // A Provider recorded before `provider add` checked its default can
    // name a Model that cannot call tools as the Space default.
    let (provider, good, bad) = (Id::new(), Id::new(), Id::new());
    let model = |id: Id, name: &str, tools: bool| {
        json!({
            "id": id,
            "name": name,
            "context_limit": 128_000,
            "max_output": 8_192,
            "reads_images": false,
            "thinks": false,
            "tools": tools,
            "thinking_levels": [],
        })
    };
    running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "legacy provider",
            vec![EventDraft::new(
                EventKind::ProviderAdded,
                Author::User(owner),
                json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:1/v1",
                    "models": [model(good, "good", true), model(bad, "bad", false)],
                    "default_model": bad,
                    "thinking": "medium",
                }),
            )],
        ))
        .await
        .unwrap();
    // The running server applies commands' events itself, so restart to
    // replay the seeded record into the projection.
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let home = test_home(dir.path());
    rebuild_projections_offline(&home).await;
    let running = crate::start(home, 0).await.unwrap();
    let token = sign_in(&running, "Ada").await;
    let mut socket = open_socket(&running, &token).await;

    // A Bot with its own runnable Model can reset to the broken default.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: Some(good),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let scout: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let reset = CommandCall::BotUpdate(BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot: scout,
        name: None,
        reset_model: true,
        reset_thinking: false,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: None,
        thinking: None,
        response_mode: None,

        instructions: None,
        clear_instructions: false,
        computer: None,
    });
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(&mut socket, Id::new(), reset.clone()).await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "the Model cannot call tools, so a Bot cannot use it"),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused reset records nothing"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot: scout }).await;
    assert_eq!(
        shown["bot"]["model"],
        json!(good),
        "the Bot keeps its Model"
    );

    // Once the default Model can call tools, the same reset succeeds.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: good },
    )
    .await;
    let done = command(&mut socket, Id::new(), reset).await;
    assert_eq!(done["model"], json!(null));
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_reset_keeps_a_thinking_level_its_next_model_can_use() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![
                model_spec("fast", false, true, Vec::new()),
                model_spec("narrow", true, true, vec![ThinkingLevel::Low]),
                model_spec(
                    "thinker",
                    true,
                    true,
                    vec![ThinkingLevel::Low, ThinkingLevel::High],
                ),
            ],
        ),
    )
    .await;
    // `fast` is the Space default; the Bot uses the thinking Model.
    let fast: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    let narrow: Id = serde_json::from_value(added["models"][1]["id"].clone()).unwrap();
    let thinker: Id = serde_json::from_value(added["models"][2]["id"].clone()).unwrap();
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::High),
            model: Some(thinker),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let reset = |reset_model: bool, reset_thinking: bool| {
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model,
            reset_thinking,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        })
    };

    // A reset alone would leave the Bot on a Model that cannot think,
    // which only fails at its next run: refuse it and name the fix.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(&mut socket, Id::new(), reset(true, false)).await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("cannot think") && message.contains("--reset-thinking")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused reset records nothing"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["model"], json!(thinker));

    // When the default Model thinks, but not at the level the Bot keeps,
    // resetting only the model is also refused.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: narrow },
    )
    .await;
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(&mut socket, Id::new(), reset(true, false)).await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not accept") && message.contains("--reset-thinking")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    // Once the Space default is a Model that accepts the level, the same
    // reset succeeds and the level stays.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: thinker },
    )
    .await;
    let done = command(&mut socket, Id::new(), reset(true, false)).await;
    assert_eq!(done["model"], json!(null));
    assert_eq!(done["thinking"], json!("high"));

    // Resetting both back onto a non-thinking default leaves a runnable Bot.
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: Some(thinker),
            thinking: None,
            response_mode: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: fast },
    )
    .await;
    let done = command(&mut socket, Id::new(), reset(true, true)).await;
    assert_eq!(done["model"], json!(null));
    assert_eq!(done["thinking"], json!(null));
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_admin_makes_one_model_the_space_default() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_two("http://127.0.0.1:1/v1".to_owned()),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let alpha: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    let beta: Id = serde_json::from_value(added["models"][1]["id"].clone()).unwrap();
    let defaults = |models: &[Value]| {
        models
            .iter()
            .filter(|model| model["is_default"] == json!(true))
            .cloned()
            .collect::<Vec<_>>()
    };

    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let models = models.as_array().unwrap();
    assert_eq!(defaults(models).len(), 1);
    assert_eq!(defaults(models)[0]["id"], json!(alpha));

    // The Admin moves the default to the other Model of the Provider.
    let command_id = Id::new();
    let changed = command(
        &mut socket,
        command_id,
        CommandCall::ModelDefault { model: beta },
    )
    .await;
    assert_eq!(changed["provider"], json!(provider));
    assert_eq!(changed["default_model"], json!(beta));

    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let models = models.as_array().unwrap();
    assert_eq!(models.len(), 2, "the whole Model list stays");
    let default = defaults(models);
    assert_eq!(default.len(), 1, "exactly one Model is the default");
    assert_eq!(default[0]["id"], json!(beta));
    assert!(
        models.iter().any(|model| model["id"] == json!(alpha)),
        "the other Model keeps its identity"
    );

    // The record holds one Provider refresh naming the whole Model list.
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let refreshed: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::ProviderModelsUpdated)
        .collect();
    assert_eq!(refreshed.len(), 1);
    assert_eq!(refreshed[0].data["provider"], json!(provider));
    assert_eq!(refreshed[0].data["default_model"], json!(beta));
    let recorded = refreshed[0].data["models"].as_array().unwrap();
    assert_eq!(recorded.len(), 2);
    assert!(recorded.iter().any(|model| model["id"] == json!(alpha)));
    assert!(recorded.iter().any(|model| model["id"] == json!(beta)));

    // A retried command replays its confirmation and writes nothing.
    let last = running.test_fields().store.last_seq().await.unwrap();
    let retried = command(
        &mut socket,
        command_id,
        CommandCall::ModelDefault { model: beta },
    )
    .await;
    assert_eq!(retried, changed);
    assert_eq!(running.test_fields().store.last_seq().await.unwrap(), last);

    // A second Provider's Model is a different default: connecting it
    // moves the default, and naming the first Provider's Model back moves
    // the one default again without losing the other Provider's Models.
    let other = command(
        &mut socket,
        Id::new(),
        provider_add("http://127.0.0.1:2/v1".to_owned()),
    )
    .await;
    let other_provider: Id = serde_json::from_value(other["provider"].clone()).unwrap();
    let other_model: Id = serde_json::from_value(other["models"][0]["id"].clone()).unwrap();
    let moved = command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: beta },
    )
    .await;
    assert_eq!(moved["provider"], json!(provider));
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let models = models.as_array().unwrap();
    assert_eq!(defaults(models).len(), 1);
    assert_eq!(defaults(models)[0]["id"], json!(beta));
    assert!(models.iter().any(|model| model["id"] == json!(other_model)));
    assert!(
        models
            .iter()
            .any(|model| model["provider"] == json!(other_provider))
    );

    // A Model the Space does not offer cannot become the default.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let missing = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: Id::new() },
    )
    .await;
    assert!(
        matches!(missing, Err((ErrorCode::NotFound, ref message)) if message.contains("no such Model")),
        "{missing:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    // Only the Admin sets the Space's default Model.
    let grace_token = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace_token).await;
    // The connection may offer the Member a first Bot before it runs a
    // command; the no-op command settles that append.
    command(&mut grace_socket, Id::new(), CommandCall::PreferenceList).await;
    // The fixture's join wrote an event; refused commands write nothing after
    // it.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut grace_socket,
        Id::new(),
        CommandCall::ModelDefault { model: alpha },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );
    grace_socket.close(None).await.unwrap();

    // The default replays from the record after a restart.
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let models = models.as_array().unwrap();
    let default = defaults(models);
    assert_eq!(default.len(), 1, "the replay holds one default");
    assert_eq!(default[0]["id"], json!(beta), "the default replays");
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_cannot_call_tools_cannot_be_the_default() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![
                model_spec("fast", false, true, Vec::new()),
                model_spec("no-tools", false, false, Vec::new()),
            ],
        ),
    )
    .await;
    let no_tools: Id = serde_json::from_value(added["models"][1]["id"].clone()).unwrap();
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: no_tools },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "the Model cannot call tools, so a Bot cannot use it"),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );
    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    let default = models
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["is_default"] == json!(true))
        .expect("a default stays");
    assert_eq!(default["name"], "fast");
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_key_never_reaches_disk_in_plaintext() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    let secret = "sk-unique-review-secret";

    let mut add = provider_base(base);
    if let CommandCall::ProviderAdd(arguments) = &mut add {
        arguments.api_key = secret.to_owned();
    }
    command(&mut socket, Id::new(), add).await;

    let mut found = Vec::new();
    let mut pending = vec![running.server_home()];
    while let Some(path) = pending.pop() {
        for entry in std::fs::read_dir(&path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if let Ok(bytes) = std::fs::read(&path)
                && bytes
                    .windows(secret.len())
                    .any(|window| window == secret.as_bytes())
            {
                found.push(path);
            }
        }
    }
    assert!(found.is_empty(), "plaintext key found in {found:?}");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_provider_test_probes_a_draft_address_with_its_sealed_key() {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
    use axum::response::IntoResponse;
    use axum::routing::get;

    let endpoint = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            let authorized = headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                == Some("Bearer sk-test");
            if !authorized {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error": {"message": "bad key"}})),
                )
                    .into_response();
            }
            axum::Json(json!({"data": [{"id": "m1", "context_window": 4096}]})).into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });

    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "m1".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            default_model: None,
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();

    // The form tests a new address and protocol before Save. It sends no key,
    // so the probe reuses the Provider's sealed key and answers with a listing.
    let tested = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderTest(ProviderTest {
            provider: Some(provider),
            vendor: None,
            base_url: Some(format!("http://{address}/v1")),
            protocol: Some(ProviderProtocol::OpenAiResponses),
            api_key: String::new(),
            model: None,
        }),
    )
    .await;
    assert_eq!(tested["ok"], json!(true), "{tested}");
    assert_eq!(tested["model_count"], json!(1), "{tested}");

    // An explicitly typed draft key replaces the sealed one rather than being
    // ignored, so a wrong key answers 401.
    let wrong = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderTest(ProviderTest {
            provider: Some(provider),
            vendor: None,
            base_url: Some(format!("http://{address}/v1")),
            protocol: Some(ProviderProtocol::OpenAiResponses),
            api_key: "sk-wrong".to_owned(),
            model: None,
        }),
    )
    .await;
    assert_eq!(wrong["ok"], json!(false), "{wrong}");
    assert_eq!(wrong["status"], json!("auth_failed"), "{wrong}");
    assert_eq!(wrong["http_status"], json!(401), "{wrong}");

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn vendor_live_discovery_curates_enabled_models_and_preserves_disabled_across_refresh() {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (catalog_base, catalog_task) = fake_catalog().await;
    let expanded = Arc::new(AtomicBool::new(false));
    let expanded_route = Arc::clone(&expanded);
    let endpoint = Router::new().route(
        "/v1/models",
        get(move |headers: HeaderMap| {
            let expanded = Arc::clone(&expanded_route);
            async move {
                let authorized = headers
                    .get(AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    == Some("Bearer sk-live");
                if !authorized {
                    return (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"error": {"message": "bad key"}})),
                    )
                        .into_response();
                }
                let mut data = vec![
                    json!({"id": "fake-tool"}),
                    json!({"id": "fake-fresh", "context_window": 32_000, "max_output_tokens": 4_096}),
                    json!({"id": "text-embedding-3-large"}),
                    json!({"id": "whisper-1"}),
                ];
                if expanded.load(Ordering::SeqCst) {
                    data.push(json!({"id": "fake-v3", "context_window": 64_000}));
                }
                axum::Json(json!({"data": data})).into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });

    let (_dir, running, invite) = running_with_config(&format!(
        "[catalog]\nurl = \"{catalog_base}\"\nrefresh_hours = 24\n"
    ))
    .await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;

    // Previewing a vendor without `/v1` suggests the `/v1` sibling while returning
    // filtered, catalog-enriched models from the live endpoint.
    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: Some("fake".to_owned()),
            base_url: format!("http://{address}"),
            protocol: None,
            api_key: Some("sk-live".to_owned()),
            metadata_vendor: None,
            models: Vec::new(),
            discover: true,
        }),
    )
    .await;
    assert_eq!(preview["vendor"], "fake");
    assert_eq!(preview["discovery_mode"], "discover");
    assert_eq!(
        preview["suggested_base_url"],
        format!("http://{address}/v1")
    );
    let names: Vec<&str> = preview["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["fake-tool", "fake-fresh", "whisper-1"]);
    assert_eq!(preview["models"][0]["source"]["kind"], "catalog");
    assert_eq!(preview["models"][1]["source"]["kind"], "discovered");

    // Auth failures refuse honestly rather than falling back to the catalog.
    let unauthorized = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            vendor: "fake".to_owned(),
            name: None,
            api_key: "sk-wrong".to_owned(),
            base_url: Some(format!("http://{address}/v1")),
            protocol: None,
            thinking: None,
            discover: true,
            enabled_models: Vec::new(),
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert!(matches!(unauthorized, Err((ErrorCode::InvalidArgument, _))));

    // Unknown enabled_models are refused instead of silently dropped.
    let unknown = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            vendor: "fake".to_owned(),
            name: None,
            api_key: "sk-live".to_owned(),
            base_url: Some(format!("http://{address}/v1")),
            protocol: None,
            thinking: None,
            discover: true,
            enabled_models: vec!["no-such-model".to_owned()],
            default_model: None,
            personal: false,
        }),
    )
    .await;
    assert!(matches!(unknown, Err((ErrorCode::InvalidArgument, _))));

    // Connecting with an allowlist stores every discovered chat model, keeps the
    // unpicked ones disabled, and chooses the default from the enabled subset.
    let connected = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            vendor: "fake".to_owned(),
            name: None,
            api_key: "sk-live".to_owned(),
            base_url: Some(format!("http://{address}/v1")),
            protocol: None,
            thinking: None,
            discover: true,
            enabled_models: vec!["fake-fresh".to_owned()],
            default_model: None,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(connected["provider"].clone()).unwrap();
    assert_eq!(connected["default_model"], "fake-fresh");
    let models = connected["models"].as_array().unwrap();
    assert_eq!(models.len(), 3);
    let disabled_tool = models.iter().find(|m| m["name"] == "fake-tool").unwrap();
    assert_eq!(disabled_tool["overrides"]["enabled"], false);
    let enabled_fresh = models.iter().find(|m| m["name"] == "fake-fresh").unwrap();
    assert!(enabled_fresh["overrides"]["enabled"].is_null());

    // Refreshing from the live endpoint adds newly published models while keeping
    // the previously disabled model disabled.
    expanded.store(true, Ordering::SeqCst);
    let refreshed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    assert_eq!(refreshed["refreshed_from"], "endpoint");
    let refreshed_models = refreshed["models"].as_array().unwrap();
    let refreshed_names: Vec<&str> = refreshed_models
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        refreshed_names,
        ["fake-tool", "fake-fresh", "whisper-1", "fake-v3"]
    );
    let tool_after = refreshed_models
        .iter()
        .find(|m| m["name"] == "fake-tool")
        .unwrap();
    assert_eq!(
        tool_after["overrides"]["enabled"], false,
        "a model disabled during connect must remain disabled across refresh"
    );

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn vendor_live_discovery_falls_back_to_catalog_only_on_unsupported_listing() {
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;

    let (catalog_base, catalog_task) = fake_catalog().await;
    let endpoint = Router::new().route("/v1/models", get(|| async { StatusCode::NOT_FOUND }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });

    let (_dir, running, invite) = running_with_config(&format!(
        "[catalog]\nurl = \"{catalog_base}\"\nrefresh_hours = 24\n"
    ))
    .await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;

    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: Some("fake".to_owned()),
            base_url: format!("http://{address}/v1"),
            protocol: None,
            api_key: Some("sk-live".to_owned()),
            metadata_vendor: None,
            models: Vec::new(),
            discover: true,
        }),
    )
    .await;
    assert_eq!(preview["discovery_mode"], "catalog");
    assert_eq!(preview["models"].as_array().unwrap().len(), 2);

    let connected = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            vendor: "fake".to_owned(),
            name: None,
            api_key: "sk-live".to_owned(),
            base_url: Some(format!("http://{address}/v1")),
            protocol: None,
            thinking: None,
            discover: true,
            enabled_models: vec!["fake-tool".to_owned()],
            default_model: None,
            personal: false,
        }),
    )
    .await;
    let models = connected["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    let disabled = models.iter().find(|m| m["name"] != "fake-tool").unwrap();
    assert_eq!(disabled["overrides"]["enabled"], false);

    // Rejecting vendor + metadata_vendor matches provider_add's contract.
    let duplicate_meta = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: Some("fake".to_owned()),
            base_url: format!("http://{address}/v1"),
            protocol: None,
            api_key: Some("sk-live".to_owned()),
            metadata_vendor: Some("fake".to_owned()),
            models: Vec::new(),
            discover: true,
        }),
    )
    .await;
    assert!(matches!(
        duplicate_meta,
        Err((ErrorCode::InvalidArgument, _))
    ));

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_enabled_models_personal_connect_and_v1_auth_propagation() {
    use axum::Router;
    use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
    use axum::response::IntoResponse;
    use axum::routing::get;

    let (catalog_base, catalog_task) = fake_catalog().await;
    let endpoint = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            let authorized = headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                == Some("Bearer sk-live");
            if !authorized {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error": {"message": "bad key"}})),
                )
                    .into_response();
            }
            axum::Json(json!({
                "data": [
                    {"id": "fake-tool", "context_window": 1000},
                    {"id": "custom-extra", "context_window": 4096}
                ]
            }))
            .into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });

    let (_dir, running, invite) = running_with_config(&format!(
        "[catalog]\nurl = \"{catalog_base}\"\nrefresh_hours = 24\n"
    ))
    .await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), CommandCall::CatalogRefresh).await;

    // Preview on a non-/v1 base whose /v1 sibling returns 401 must propagate
    // the auth failure rather than masking it as 404 catalog fallback.
    let v1_auth = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderPreview(ProviderPreview {
            vendor: Some("fake".to_owned()),
            base_url: format!("http://{address}"),
            protocol: None,
            api_key: Some("sk-wrong".to_owned()),
            metadata_vendor: None,
            models: Vec::new(),
            discover: true,
        }),
    )
    .await;
    assert!(
        matches!(v1_auth, Err((ErrorCode::InvalidArgument, ref msg)) if msg.contains("401")),
        "expected HTTP 401 propagation, got {v1_auth:?}"
    );

    // Custom provider_add refuses selected_models + enabled_models together.
    let both = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{address}/v1"),
            api_key: "sk-live".to_owned(),
            declarations: Vec::new(),
            default_model: None,
            thinking: None,
            vendor: None,
            metadata_vendor: None,
            discover: true,
            selected_models: vec!["fake-tool".to_owned()],
            enabled_models: vec!["fake-tool".to_owned()],
            personal: false,
        }),
    )
    .await;
    assert!(matches!(both, Err((ErrorCode::InvalidArgument, _))));

    // Custom provider_add with enabled_models keeps every discovered model,
    // marks unselected disabled, and preserves that across refresh.
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{address}/v1"),
            api_key: "sk-live".to_owned(),
            declarations: Vec::new(),
            default_model: None,
            thinking: None,
            vendor: None,
            metadata_vendor: None,
            discover: true,
            selected_models: Vec::new(),
            enabled_models: vec!["custom-extra".to_owned()],
            personal: false,
        }),
    )
    .await;
    let custom_id: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let custom_models = added["models"].as_array().unwrap();
    assert_eq!(custom_models.len(), 2);
    assert_eq!(
        custom_models
            .iter()
            .find(|m| m["name"] == "fake-tool")
            .unwrap()["overrides"]["enabled"],
        false
    );
    let refreshed = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRefresh {
            provider: custom_id,
        },
    )
    .await;
    assert_eq!(
        refreshed["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "fake-tool")
            .unwrap()["overrides"]["enabled"],
        false
    );

    // Personal ProviderConnect rejects default_model but accepts enabled_models.
    let personal_default = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            vendor: "fake".to_owned(),
            name: None,
            api_key: "sk-live".to_owned(),
            base_url: Some(format!("http://{address}/v1")),
            protocol: None,
            thinking: None,
            discover: true,
            enabled_models: vec!["fake-tool".to_owned()],
            default_model: Some("fake-tool".to_owned()),
            personal: true,
        }),
    )
    .await;
    assert!(matches!(
        personal_default,
        Err((ErrorCode::InvalidArgument, _))
    ));

    let personal = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderConnect(ProviderConnect {
            vendor: "fake".to_owned(),
            name: None,
            api_key: "sk-live".to_owned(),
            base_url: Some(format!("http://{address}/v1")),
            protocol: None,
            thinking: None,
            discover: true,
            enabled_models: vec!["fake-tool".to_owned()],
            default_model: None,
            personal: true,
        }),
    )
    .await;
    assert_eq!(personal["scope"], "personal");
    assert_eq!(
        personal["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "custom-extra")
            .unwrap()["overrides"]["enabled"],
        false
    );

    socket.close(None).await.unwrap();
    endpoint_task.abort();
    catalog_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_provider_matches_known_models_from_catalog_and_searches_specs() {
    use axum::Router;
    use axum::routing::get;

    let endpoint = Router::new().route(
        "/v1/models",
        get(|| async {
            axum::Json(json!({"data": [
                {"id": "deepseek-v4.1-flash"},
                {"id": "my-private-alias"},
            ]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let endpoint_task = tokio::spawn(async move {
        let _ = axum::serve(listener, endpoint).await;
    });
    let (_dir, running, invite) = running().await;
    neha_space::test_support::server::use_full_catalog_seed_for_test(&running);
    let mut socket = admin_socket(&running, &invite).await;

    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: Some("Local Proxy".to_owned()),
            declarations: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::OpenAiResponses,
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            default_model: Some("deepseek-v4.1-flash".to_owned()),
            thinking: None,
            vendor: None,
            discover: true,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let models = added["models"].as_array().unwrap();
    let ds = models
        .iter()
        .find(|m| m["name"] == "deepseek-v4.1-flash")
        .expect("deepseek-v4.1-flash present");
    assert_eq!(ds["context_limit"], 1_000_000);
    assert_eq!(ds["max_output"], 384_000);
    assert_eq!(ds["reads_images"], true);
    assert_eq!(ds["tools"], true);
    assert_eq!(ds["thinks"], true);
    assert_eq!(ds["metadata_unavailable"], false);
    assert_eq!(ds["field_sources"]["max_output"], "catalog");
    assert!(ds.get("pricing").is_none() || ds["pricing"].is_null());

    let alias = models
        .iter()
        .find(|m| m["name"] == "my-private-alias")
        .expect("unknown alias present");
    assert_eq!(alias["metadata_unavailable"], true);
    assert_eq!(alias["field_sources"]["max_output"], "fallback");

    let hits = command(
        &mut socket,
        Id::new(),
        CommandCall::CatalogSearch(neha::surface::CatalogSearch {
            query: "deepseek v4.1 flash".to_owned(),
            protocol: ProviderProtocol::OpenAiResponses,
            limit: Some(5),
        }),
    )
    .await;
    let hits = hits.as_array().unwrap();
    assert!(!hits.is_empty());
    assert_eq!(hits[0]["context_limit"], 1_000_000);
    assert_eq!(hits[0]["max_output"], 384_000);
    assert_eq!(hits[0]["reads_images"], true);
    assert!(hits[0].get("pricing").is_none());

    let too_long = try_command(
        &mut socket,
        Id::new(),
        CommandCall::CatalogSearch(neha::surface::CatalogSearch {
            query: "a".repeat(257),
            protocol: ProviderProtocol::OpenAiResponses,
            limit: None,
        }),
    )
    .await;
    assert!(matches!(too_long, Err((ErrorCode::InvalidArgument, _))));

    let with_nul = try_command(
        &mut socket,
        Id::new(),
        CommandCall::CatalogSearch(neha::surface::CatalogSearch {
            query: "deepseek\0flash".to_owned(),
            protocol: ProviderProtocol::OpenAiResponses,
            limit: None,
        }),
    )
    .await;
    assert!(matches!(with_nul, Err((ErrorCode::InvalidArgument, _))));

    // Stop the endpoint and verify editing a cross-vendor matched model still
    // works offline without losing its matched metadata.
    endpoint_task.abort();
    let ds_id: Id = serde_json::from_value(ds["id"].clone()).unwrap();
    let edited = command(
        &mut socket,
        Id::new(),
        CommandCall::ModelSet(neha::surface::ModelSet {
            model: ds_id,
            overrides: neha::surface::ModelOverrides {
                reads_images: Some(false),
                ..Default::default()
            },
        }),
    )
    .await;
    let edited_ds = edited["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == ds["id"])
        .expect("edited deepseek model");
    assert_eq!(edited_ds["context_limit"], 1_000_000);
    assert_eq!(edited_ds["max_output"], 384_000);
    assert_eq!(edited_ds["reads_images"], false);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
