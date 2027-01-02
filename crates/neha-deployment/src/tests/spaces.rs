use neha_host::store::SpaceStatus;

use super::*;

#[test]
fn multi_space_s3_uploads_are_isolated_by_space_prefix() {
    neha_blob::blobs::test_s3::block_on(async {
        let Some(storage) = neha_blob::blobs::test_s3::storage() else {
            return;
        };
        let fixture = Fixture::builder()
            .storage(Storage::S3(storage.clone()))
            .start()
            .await;
        let root_cookie = fixture.set_up().await;
        let bytes = b"the same bytes in both Spaces";
        let digest = neha::blob::digest(bytes);
        let mut expected = Vec::new();

        for name in ["First", "Second"] {
            let space = fixture.create_space(&root_cookie, name).await;
            let id: Id = serde_json::from_value(space["id"].clone()).unwrap();
            let address = space["address"].as_str().unwrap();
            let (host, cookie) = fixture
                .enter_space(&root_cookie, &id.to_string(), address)
                .await;
            let server = fixture
                ._running
                .hosting
                .spaces
                .read()
                .await
                .get(&id)
                .cloned()
                .expect("the Space is open")
                .server
                .clone();
            let owner = server
                .identity
                .owner_account()
                .await
                .unwrap()
                .expect("the delegated Owner");
            let created = execute_test_command(
                &server,
                &owner,
                CommandCall::BotCreate(neha::surface::BotCreate {
                    description: None,
                    name: "Uploader".to_owned(),
                    computer: None,
                    thinking: None,
                    model: None,
                    picture: None,

                    instructions: None,
                }),
            )
            .await
            .expect("the Bot");
            let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
            let uploaded = fixture
                .client
                .post(format!("{}/api/chats/{chat}/files", fixture.base))
                .query(&[("name", "same.txt"), ("media_type", "text/plain")])
                .header(reqwest::header::HOST, &host)
                .header(reqwest::header::COOKIE, &cookie)
                .header(reqwest::header::CONTENT_TYPE, "text/plain")
                .body(bytes.to_vec())
                .send()
                .await
                .expect("the upload response");
            assert_eq!(uploaded.status(), StatusCode::OK, "{name}");
            expected.push((
                format!("spaces/{id}/{}/{}", &digest[..2], digest),
                bytes.len() as u64,
            ));
        }

        fixture._running.shutdown().await;
        expected.sort();
        assert_eq!(neha_blob::blobs::test_s3::objects(&storage).await, expected);
    });
}

async fn catalog_document() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        r#"{
            "fake": {
                "id": "fake",
                "name": "Fake",
                "npm": "@ai-sdk/openai",
                "env": ["FAKE_API_KEY"],
                "models": {
                    "fake-model": {
                        "id": "fake-model",
                        "name": "Fake Model",
                        "attachment": false,
                        "reasoning": false,
                        "tool_call": true,
                        "release_date": "2025-01-01",
                        "limit": {"context": 128000, "output": 8192}
                    }
                }
            }
        }"#,
    )
}

#[tokio::test]
async fn hosted_spaces_share_only_their_http_pools() {
    let worker_config = neha_supervisor_client::WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "supervisor-token",
        false,
        Duration::from_secs(1),
    );
    let fixture = Fixture::builder()
        .worker_config(worker_config)
        .single_space()
        .deployment(neha_space::config::DeploymentMode::Local)
        .start()
        .await;
    let hosting = Arc::clone(&fixture._running.hosting);
    let account = hosting
        .cp
        .store()
        .create_account("shared-pools@example.com", "Owner", "hash", false, 10)
        .await
        .expect("an account");

    let catalog_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a catalog listener");
    let catalog_url = format!(
        "http://{}/catalog.json",
        catalog_listener.local_addr().expect("a catalog address")
    );
    let catalog_router = Router::new().route("/catalog.json", axum::routing::get(catalog_document));
    tokio::spawn(async move {
        let _ = axum::serve(catalog_listener, catalog_router).await;
    });

    let open = |address: &str, name: &str, refresh_hours: u64, query: &str| {
        let hosting = Arc::clone(&hosting);
        let account_id = account.id;
        let address = address.to_owned();
        let name = name.to_owned();
        let catalog_url = catalog_url.clone();
        let query = query.to_owned();
        async move {
            let space = hosting
                .cp
                .store()
                .reserve_space(Id::new(), &address, &name, account_id, 10, None)
                .await
                .expect("a reserved Space");
            let home = hosting.space_path(space.id);
            std::fs::create_dir_all(&home).expect("the Space home");
            std::fs::write(
                home.join("config.toml"),
                format!(
                    "[catalog]\nurl = \"{catalog_url}?{query}\"\nrefresh_hours = {refresh_hours}\n"
                ),
            )
            .expect("the Space catalog config");
            hosting
                .cp
                .spaces()
                .activate_space(space.id)
                .await
                .expect("the active Space");
            hosting
                .open_runtime(&space.address)
                .await
                .expect("the open Space")
        }
    };
    let first = open("first", "First", 11, "space=first").await;
    let second = open("second", "Second", 22, "space=second").await;

    let first_pools = neha_space::server::test_support::http_pools_for_test(&first.server);
    let second_pools = neha_space::server::test_support::http_pools_for_test(&second.server);
    assert!(!neha_space::server::test_support::model_ptr_eq_for_test(
        &first.server,
        &second.server
    ));
    assert!(Arc::ptr_eq(&first_pools.model, &second_pools.model));
    assert!(!neha_space::server::test_support::catalog_ptr_eq_for_test(
        &first.server,
        &second.server
    ));
    assert!(Arc::ptr_eq(
        first_pools.catalog.as_ref().unwrap(),
        second_pools.catalog.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(&first_pools.oauth, &second_pools.oauth));
    assert!(Arc::ptr_eq(&first_pools.push, &second_pools.push));
    let first_workers = neha_space::server::test_support::worker_runtime(&first.server).unwrap();
    let second_workers = neha_space::server::test_support::worker_runtime(&second.server).unwrap();
    assert!(Arc::ptr_eq(
        first_pools.worker.as_ref().unwrap(),
        second_pools.worker.as_ref().unwrap()
    ));

    let pools = [
        &first_pools.model,
        first_pools.catalog.as_ref().unwrap(),
        &first_pools.oauth,
        &first_pools.push,
        first_pools.worker.as_ref().unwrap(),
    ];
    for (index, pool) in pools.iter().enumerate() {
        for other in &pools[index + 1..] {
            assert!(!Arc::ptr_eq(pool, other), "different policies share a pool");
        }
    }

    let first_catalog = neha_space::server::test_support::catalog_for_test(&first.server);
    let second_catalog = neha_space::server::test_support::catalog_for_test(&second.server);
    assert_eq!(first_catalog.refresh_hours(), 11);
    assert_eq!(second_catalog.refresh_hours(), 22);
    let first_cache = first_catalog.status().await.unwrap().cache_path;
    let second_cache = second_catalog.status().await.unwrap().cache_path;
    assert_ne!(first_cache, second_cache);
    assert!(first_catalog.status().await.unwrap().builtin);
    assert!(second_catalog.status().await.unwrap().builtin);
    first_catalog.refresh().await.unwrap();
    assert!(!first_catalog.status().await.unwrap().builtin);
    assert!(
        second_catalog.status().await.unwrap().builtin,
        "one Space's catalog refresh populated another Space's cache"
    );
    assert_eq!(
        first_catalog.status().await.unwrap().source,
        format!("{catalog_url}?space=first")
    );
    second_catalog.refresh().await.unwrap();
    assert_eq!(
        second_catalog.status().await.unwrap().source,
        format!("{catalog_url}?space=second")
    );

    let first_oauth = neha_space::server::test_support::oauth_for_test(&first.server);
    let second_oauth = neha_space::server::test_support::oauth_for_test(&second.server);
    let sign_in = Id::new();
    first_oauth
        .remember_nonce(
            "shared-pool",
            sign_in,
            "first-nonce",
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    second_oauth
        .remember_nonce(
            "shared-pool",
            sign_in,
            "second-nonce",
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    assert_eq!(
        first_oauth.nonce("shared-pool", sign_in).await,
        Some("first-nonce".to_owned())
    );
    assert_eq!(
        second_oauth.nonce("shared-pool", sign_in).await,
        Some("second-nonce".to_owned())
    );
    first_oauth.forget_nonce("shared-pool", sign_in).await;
    assert_eq!(first_oauth.nonce("shared-pool", sign_in).await, None);
    assert_eq!(
        second_oauth.nonce("shared-pool", sign_in).await,
        Some("second-nonce".to_owned())
    );

    assert_ne!(
        neha_space::server::test_support::push_key_for_test(&first.server)
            .await
            .unwrap(),
        neha_space::server::test_support::push_key_for_test(&second.server)
            .await
            .unwrap()
    );
    let computer = Id::new();
    first_workers.set_epoch(41);
    first_workers.set_phase(computer, neha_space::workers::WorkerPhase::Awake);
    assert_eq!(second_workers.epoch(), 0);
    assert_eq!(
        second_workers.phase(computer),
        neha_space::workers::WorkerPhase::Asleep
    );
}

#[tokio::test]
async fn disabling_a_space_closes_it_and_restore_reopens_without_changing_quota() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    let quota = root["space_quota"].clone();
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Freeze Me"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("a Space");
    let id = created["space"]["id"].as_str().expect("a Space id");
    let address = created["space"]["address"].as_str().expect("an address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&root_cookie, id, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    let disabled = disabled.json::<Value>().await.expect("the disabled Space");
    assert_eq!(disabled["id"], id);
    assert_eq!(disabled["name"], json!("Freeze Me"));
    assert_eq!(disabled["address"], address);
    assert_eq!(disabled["owner_email"], json!("owner@example.com"));
    assert_eq!(disabled["status"], json!("disabled"));
    assert_eq!(disabled["created_at"], created["space"]["created_at"]);
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(&root_cookie),
                json!({})
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_id)
            .is_none()
    );
    let listed = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Spaces");
    assert_eq!(listed["spaces"][0]["status"], json!("disabled"));
    assert_eq!(
        listed["spaces"][0]["owner_email"],
        json!("owner@example.com")
    );
    let root_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    assert_eq!(root_after["space_quota"], quota);

    let restored = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let restored = restored.json::<Value>().await.expect("the restored Space");
    assert_eq!(restored["status"], json!("active"));
    let (restored_host, restored_cookie) = fixture.enter_space(&root_cookie, id, address).await;
    assert_eq!(restored_host, space_host);
    assert_eq!(
        fixture
            .get("/api/me", &restored_host, Some(&restored_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/admin/spaces/{id}"),
                DOMAIN,
                Some(&root_cookie),
                json!({"disabled": true})
            )
            .await
            .status(),
        StatusCode::OK
    );
    let path = fixture._running.hosting.space_path(space_id);
    std::fs::remove_dir_all(&path).expect("remove the closed Space home");
    std::fs::write(&path, b"not a directory").expect("make the Space home unopenable");
    let failed_restore = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(failed_restore.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let listed = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Spaces");
    assert_eq!(listed["spaces"][0]["status"], json!("disabled"));
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(&root_cookie),
                json!({})
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let root_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    assert_eq!(root_after["space_quota"], quota);
}

#[tokio::test]
async fn an_http_origin_is_only_for_a_loopback_development_listener() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let refused = Hosting::start(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "neha.test".to_owned(),
            origin: "http://neha.test".to_owned(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
    )
    .await;
    assert!(refused.is_err(), "a public http origin must be refused");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let port = listener.local_addr().expect("an address").port();
    let running = Hosting::start(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: "localhost".to_owned(),
            origin: format!("http://localhost:{port}"),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
    )
    .await
    .expect("a loopback http deployment");
    assert_eq!(running.domain(), "localhost");
    running.shutdown().await;
}

#[tokio::test]
async fn a_stable_localhost_subdomain_origin_serves_config() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let port = listener.local_addr().expect("an address").port();
    let host = format!("neha-{}.localhost", Id::new());
    let origin = format!("http://{host}:{port}");
    let running = Hosting::start(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: host.clone(),
            origin: origin.clone(),
            external_origin: None,
            ui: None,
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
    )
    .await
    .expect("the stable Local origin starts");
    let response = reqwest::Client::builder()
        .tls_certs_only(std::iter::empty())
        .build()
        .expect("a loopback client")
        .get(format!("http://127.0.0.1:{port}/api/host/config"))
        .header(reqwest::header::HOST, format!("{host}:{port}"))
        .send()
        .await
        .expect("the config response");
    assert_eq!(response.status(), StatusCode::OK);
    let config: Value = response.json().await.expect("config");
    assert_eq!(config["root_origin"], json!(origin));
    assert_eq!(config["passkey_enabled"], json!(true));
    running.shutdown().await;
}

#[tokio::test]
async fn the_single_origin_space_invite_page_serves_the_space_client() {
    let ui = tempfile::tempdir().expect("a browser client directory");
    std::fs::write(
        ui.path().join("index.html"),
        "<title>Space invitation</title>",
    )
    .expect("the host client");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let running = Hosting::start(
        Config {
            root: ui.path().join("data"),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: Some(ui.path().to_owned()),
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
    )
    .await
    .expect("the deployment starts");
    let page = reqwest::Client::builder()
        .tls_certs_only(std::iter::empty())
        .build()
        .expect("a loopback client")
        .get(format!("{base}/space-invite"))
        .header(reqwest::header::HOST, DOMAIN)
        .send()
        .await
        .expect("the invitation page");
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        page.text().await.expect("the host client"),
        "<title>Space invitation</title>"
    );
    running.shutdown().await;
}

#[tokio::test]
async fn a_hosted_space_creates_its_worker_with_its_own_authority() {
    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = Arc::clone(&calls);
    let batch_calls = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let recorded_batches = Arc::clone(&batch_calls);
    let batch_status = Arc::new(AtomicU16::new(204));
    let answer = Arc::clone(&batch_status);
    let supervisor = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(body): Json<Value>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    recorded.lock().unwrap().push(body);
                    Json(json!({"container": "fake-worker"}))
                }
            }),
        )
        .route(
            "/v1/spaces/{space_id}/workers",
            delete(
                move |axum::extract::Path(space_id): axum::extract::Path<String>,
                      uri: axum::http::Uri| {
                    let recorded_batches = Arc::clone(&recorded_batches);
                    let answer = Arc::clone(&answer);
                    async move {
                        let query = uri.query().unwrap_or_default();
                        let keep_data = query
                            .split('&')
                            .find_map(|pair| pair.strip_prefix("keep_data="))
                            .unwrap_or("missing")
                            .to_owned();
                        recorded_batches.lock().unwrap().push((space_id, keep_data));
                        StatusCode::from_u16(answer.load(Ordering::Relaxed)).unwrap()
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Supervisor listener");
    let address = listener.local_addr().expect("an address");
    tokio::spawn(axum::serve(listener, supervisor).into_future());

    let config = neha_supervisor_client::WorkerConfig::for_test(
        format!("http://{address}"),
        "supervisor-token",
        false,
        Duration::from_millis(100),
    );
    let fixture = Fixture::builder().worker_config(config).start().await;
    let account = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account("worker@example.com", "Worker", "hash", false, 10)
        .await
        .expect("an account");
    let space = fixture
        ._running
        .hosting
        .create_space(&account, "Work", None)
        .await
        .expect("a Space");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space.id)
        .cloned()
        .expect("the open Space");
    let expected_origin = format!("https://{}.{}", space.address, DOMAIN);
    assert_eq!(
        neha_space::server::test_support::runtime_url_for_test(&runtime.server).as_deref(),
        Some(expected_origin.as_str())
    );
    assert_eq!(
        neha_space::server::test_support::links(&runtime.server)
            .public_host()
            .as_deref(),
        Some(expected_origin.trim_start_matches("https://"))
    );
    let computer = neha::id::Id::new();
    runtime
        .server
        .state
        .write()
        .expect("state lock")
        .computers
        .insert(
            computer,
            neha_record::state::ComputerView {
                id: computer,
                owner: account.id,
                kind: "hosted".to_owned(),
                online: false,
                working_dir: format!("workspaces/{computer}"),
                name: "Worker".to_owned(),
                sharing: neha::record::ComputerSharing::Exclusive,
                space: true,
                paired: None,
                screen: false,
                supports_local_viewing: false,
                supports_local_control: false,
                screen_viewers: None,
                app_control: false,
                permissions: vec![],
                mcp_servers: None,
                mcp_error: None,
                asleep: true,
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
                path_style: Default::default(),
                sandboxed: None,
                granted_bots: Vec::new(),
                home_bots: Vec::new(),
                ssh: None,
                ssh_status: None,
                screen_geometry: None,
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
            },
        );
    // A strictly lazy Space provisions a Worker only for demand. The Wake is
    // the demand that asks the Supervisor for this Space's own Worker.
    neha_space::server::test_support::worker_runtime(&runtime.server)
        .expect("the Space runs workers")
        .wake(computer)
        .await
        .expect("the Wake reaches the Worker manager");

    for _ in 0..50 {
        if !calls.lock().expect("calls lock").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    {
        let calls = calls.lock().expect("calls lock");
        let body = calls.first().expect("the worker was created");
        assert_eq!(body["space_id"], json!(space.id.to_string()));
        assert_eq!(
            body["public_host"],
            json!(format!("{}.{}", space.address, DOMAIN))
        );
        assert_eq!(
            body["workspace"],
            json!(format!("spaces/{}/workspaces/{computer}", space.id))
        );
    }

    let assert_batches_since = |before: usize, expected: &str| {
        let calls = batch_calls.lock().expect("the batch calls");
        let added = &calls[before..];
        assert!(!added.is_empty(), "the operation made no batch request");
        assert!(
            added
                .iter()
                .all(|(id, keep_data)| id == &space.id.to_string() && keep_data == expected),
            "the operation sent an unexpected keep_data value: {added:?}"
        );
    };

    batch_status.store(502, Ordering::Relaxed);
    let before = batch_calls.lock().expect("the batch calls").len();
    let deleted = fixture
        ._running
        .hosting
        .delete_space(&account, space.id, "Work")
        .await
        .expect("a worker cleanup failure does not undo the Space deletion");
    assert_eq!(deleted.status, SpaceStatus::Deleted);
    assert_batches_since(before, "true");

    let before = batch_calls.lock().expect("the batch calls").len();
    batch_status.store(204, Ordering::Relaxed);
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("the worker cleanup retry");
    assert_batches_since(before, "true");

    let operator = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account("operator@example.com", "Operator", "hash", true, 10)
        .await
        .expect("an Operator");
    let before = batch_calls.lock().expect("the batch calls").len();
    fixture
        ._running
        .hosting
        .restore_deleted_space(&operator, space.id)
        .await
        .expect("restore the deleted Space");
    assert_batches_since(before, "true");

    batch_status.store(502, Ordering::Relaxed);
    let before = batch_calls.lock().expect("the batch calls").len();
    assert!(
        fixture
            ._running
            .hosting
            .set_space_disabled(&operator, space.id, true)
            .await
            .is_err(),
        "a failed freeze cleanup is reported to the Operator"
    );
    assert_batches_since(before, "true");
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space.id)
            .await
            .expect("the frozen Space")
            .expect("the row remains")
            .status,
        SpaceStatus::Disabled
    );
    batch_status.store(204, Ordering::Relaxed);
    let before = batch_calls.lock().expect("the batch calls").len();
    fixture
        ._running
        .hosting
        .set_space_disabled(&operator, space.id, true)
        .await
        .expect("retry the frozen Space cleanup");
    assert_batches_since(before, "true");

    let before = batch_calls.lock().expect("the batch calls").len();
    fixture
        ._running
        .hosting
        .delete_space(&account, space.id, "Work")
        .await
        .expect("delete the Space again");
    assert_batches_since(before, "true");
    let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture
        .set_space_deleted_at(&space.id.to_string(), old)
        .await;
    batch_status.store(502, Ordering::Relaxed);
    let before = batch_calls.lock().expect("the batch calls").len();
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("the first purge attempt retains its row");
    assert_batches_since(before, "false");
    assert_eq!(
        batch_calls.lock().expect("the batch calls").len(),
        before + 1
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space.id)
            .await
            .expect("the retained Space")
            .is_some(),
        "a failed purge keeps the local row for a retry"
    );
    batch_status.store(204, Ordering::Relaxed);
    let before = batch_calls.lock().expect("the batch calls").len();
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("purge the expired Space");
    assert_batches_since(before, "false");
    assert_eq!(
        batch_calls.lock().expect("the batch calls").len(),
        before + 1
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space.id)
            .await
            .expect("the purged Space")
            .is_none(),
        "the second purge finishes the retained row"
    );
}

#[tokio::test]
async fn a_frozen_space_still_counts_against_its_owners_quota() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("quota-one@example.com", 1).await;
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({"name": "Only Space"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("a Space");
    let id = created["space"]["id"].as_str().expect("an id");

    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);

    let second = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({"name": "Second Space"}),
        )
        .await;
    assert_eq!(second.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn deleting_a_space_stops_it_hides_it_and_releases_quota_immediately() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (owner, owner_cookie) = fixture.account_cookie("delete-owner@example.com", 1).await;
    let (_other, other_cookie) = fixture.account_cookie("other@example.com", 1).await;
    let space = fixture.create_space(&owner_cookie, "Delete Me").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&owner_cookie, id, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let path = fixture._running.hosting.space_path(space_id);
    assert!(path.is_dir());
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .sealed_address(address)
            .await
            .expect("the address reservation")
    );

    let mismatch = fixture.delete_space(&owner_cookie, id, "delete me").await;
    assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        mismatch
            .json::<Value>()
            .await
            .expect("the confirmation error")["code"],
        json!("confirmation_mismatch")
    );
    for name in ["", "   ", "  Delete Me  "] {
        assert_eq!(
            fixture.delete_space(&owner_cookie, id, name).await.status(),
            StatusCode::BAD_REQUEST,
            "the confirmation must match the name exactly"
        );
    }
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK,
        "a wrong confirmation must leave the Space serving"
    );
    for cookie in [&root_cookie, &other_cookie] {
        assert_eq!(
            fixture.delete_space(cookie, id, "Delete Me").await.status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/delete"),
                DOMAIN,
                None,
                json!({"name": "Delete Me"}),
            )
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let deleted = fixture.delete_space(&owner_cookie, id, "Delete Me").await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert!(
        fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_id)
            .is_none()
    );
    assert!(
        fixture
            ._running
            .hosting
            .opening
            .lock()
            .await
            .get(&space_id)
            .is_none()
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(&owner_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&owner_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner's Spaces");
    assert!(listed["spaces"].as_array().expect("Spaces").is_empty());
    let admin_listed = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Spaces");
    let admin_spaces = admin_listed["spaces"].as_array().expect("Spaces");
    assert_eq!(admin_spaces.len(), 1);
    assert_eq!(admin_spaces[0]["id"], json!(id));
    assert_eq!(admin_spaces[0]["status"], json!("deleted"));
    assert!(admin_spaces[0]["deleted_at"].as_i64().is_some());
    let stored = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the deleted Space")
        .expect("the retained row");
    assert_eq!(stored.status, SpaceStatus::Deleted);
    assert!(stored.deleted_at.is_some());
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .active_owned(owner.id)
            .await
            .expect("the Owner's usage"),
        0
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .spaces_for_owner(owner.id)
            .await
            .expect("the Owner's Spaces")
            .is_empty()
    );
    assert!(
        path.is_dir(),
        "deletion keeps the directory during cold retention"
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .sealed_address(address)
            .await
            .expect("the sealed address")
    );
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Delete Me")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/spaces/{id}"),
                DOMAIN,
                Some(&owner_cookie),
                json!({"name": "Renamed"}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/admin/spaces/{id}"),
                DOMAIN,
                Some(&root_cookie),
                json!({"disabled": true}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Reused", address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let second = fixture.create_space(&owner_cookie, "Second Space").await;
    let second_id = second["id"].as_str().expect("the second Space id");
    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/admin/spaces/{second_id}"),
                DOMAIN,
                Some(&root_cookie),
                json!({"disabled": true}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, second_id, "Second Space")
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "a disabled Space can still be deleted by its Owner"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .active_owned(owner.id)
            .await
            .expect("the released quota"),
        0
    );
}

#[tokio::test]
async fn deleting_a_space_checks_the_name_before_stopping_its_runtime_and_runs() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Running Space").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&root_cookie, id, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open Space");
    let bot = Id::new();
    let run_id = Id::new();
    let run = running_run(bot, run_id);
    runtime
        .server
        .state
        .write()
        .expect("the Space state")
        .runs
        .insert(run_id, run);
    let pause = neha_space::server::test_support::pause_work_for_test(bot);
    let reached = pause.reached();
    neha_space::server::test_support::set_active_run_and_enqueue_for_test(
        &runtime.server,
        bot,
        run_id,
    );
    tokio::time::timeout(Duration::from_secs(2), reached)
        .await
        .expect("the Run pump reaches its pause");
    assert_eq!(
        neha_space::server::test_support::active_run_for_test(&runtime.server, bot),
        Some(run_id)
    );

    assert_eq!(
        fixture
            .delete_space(&root_cookie, id, "running space")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        neha_space::server::test_support::active_run_for_test(&runtime.server, bot),
        Some(run_id),
        "a wrong confirmation must not shut down the Run pump"
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK,
        "a wrong confirmation must leave the Space socket serving"
    );

    assert_eq!(
        fixture
            .delete_space(&root_cookie, id, "Running Space")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        neha_space::server::test_support::active_run_for_test(&runtime.server, bot),
        None,
        "deletion shuts down the pump instead of leaving an active Run behind"
    );
    pause.release();
}

#[tokio::test]
async fn deleting_a_space_while_it_opens_shuts_down_the_late_runtime() {
    let fixture = Fixture::start().await;
    let hosting = Arc::clone(&fixture._running.hosting);
    let account = hosting
        .cp
        .store()
        .create_account("open-delete@example.com", "Owner", "hash", false, 1)
        .await
        .expect("an account");
    let space_id = Id::new();
    let space = hosting
        .cp
        .store()
        .reserve_space(
            space_id,
            "open-delete",
            "Opening Space",
            account.id,
            1,
            None,
        )
        .await
        .expect("a reserved Space");
    hosting
        .cp
        .spaces()
        .activate_space(space_id)
        .await
        .expect("the active Space");
    // Pause after space() has read the active row and created its OnceCell, then
    // hold the serving map so deletion can commit before the runtime is published.
    let open_pause = hosting.pause_open_for_test(space_id);
    let open_reached = open_pause.reached();
    let opening_hosting = Arc::clone(&hosting);
    let address = space.address.clone();
    let opening = tokio::spawn(async move { opening_hosting.space(&address).await });
    tokio::time::timeout(Duration::from_secs(2), open_reached)
        .await
        .expect("space() reaches the open pause");
    let cell = hosting
        .opening
        .lock()
        .await
        .get(&space_id)
        .cloned()
        .expect("the opening cell");
    let spaces = hosting.spaces.read().await;
    open_pause.release();
    let runtime = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match cell.get() {
                Some(Ok(runtime)) => break runtime,
                Some(Err(error)) => panic!("the Space failed to open: {error:?}"),
                None => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("the Space opens");
    let bot = Id::new();
    let run_id = Id::new();
    runtime
        .server
        .state
        .write()
        .expect("the Space state")
        .runs
        .insert(run_id, running_run(bot, run_id));
    let pause = neha_space::server::test_support::pause_work_for_test(bot);
    let reached = pause.reached();
    neha_space::server::test_support::set_active_run_and_enqueue_for_test(
        &runtime.server,
        bot,
        run_id,
    );
    tokio::time::timeout(Duration::from_secs(2), reached)
        .await
        .expect("the Run pump reaches its pause");

    let deleting_hosting = Arc::clone(&hosting);
    let deleting_account = account.clone();
    // Commit the deletion and stop the late runtime directly. The public
    // `delete_space` also revokes channel connections, which enters the serving
    // map this test holds to keep the runtime unpublished; the durable delete
    // and the stop below are the two steps the race is about.
    let deleting = tokio::spawn(async move {
        let deleted = deleting_hosting
            .cp
            .spaces()
            .delete_space(
                space_id,
                deleting_account.id,
                "Opening Space",
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await
            .expect("the Space row is deleted");
        deleting_hosting.stop_space_runtime(space_id).await;
        deleted
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !hosting.opening.lock().await.contains_key(&space_id) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the deletion commits and starts stopping the runtime");
    drop(spaces);

    let late_open = opening.await.expect("the open task");
    assert!(
        matches!(late_open, Err(StatusCode::NOT_FOUND)),
        "the late open returned {:?}",
        late_open.as_ref().map(|_| ()).map_err(|status| *status)
    );
    let deleted = deleting.await.expect("the delete task");
    assert_eq!(deleted.status, SpaceStatus::Deleted);
    assert!(neha_space::server::test_support::is_closed_for_test(
        &runtime.server
    ));
    assert_eq!(
        neha_space::server::test_support::active_run_for_test(&runtime.server, bot),
        None
    );
    assert!(!hosting.spaces.read().await.contains_key(&space_id));
    assert!(!hosting.opening.lock().await.contains_key(&space_id));
    pause.release();
}

#[tokio::test]
async fn restoring_a_deleted_space_invalidates_only_its_old_credentials_without_opening_it() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_owner, owner_cookie) = fixture.account_cookie("restore-owner@example.com", 2).await;
    let space = fixture.create_space(&owner_cookie, "Restore Me").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&owner_cookie, id, address).await;
    let other = fixture.create_space(&owner_cookie, "Other Space").await;
    let other_id = other["id"].as_str().expect("the other Space id");
    let other_address = other["address"].as_str().expect("the other address");
    let (other_host, other_cookie) = fixture
        .enter_space(&owner_cookie, other_id, other_address)
        .await;
    let invitation = fixture.create_space_invitation(&owner_cookie, id).await;
    let invitation_token = space_invitation_token(&invitation);
    let handoff = fixture
        .post(
            &format!("/api/host/spaces/{id}/enter"),
            DOMAIN,
            Some(&owner_cookie),
            json!({}),
        )
        .await;
    assert_eq!(handoff.status(), StatusCode::OK);
    let handoff = handoff.json::<Value>().await.expect("an unused handoff");
    let handoff = reqwest::Url::parse(handoff["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let path = fixture._running.hosting.space_path(space_id);
    let computer = Id::new();
    let worker_token = path.join("state/workers").join(format!("{computer}.token"));
    std::fs::create_dir_all(worker_token.parent().expect("the Worker directory"))
        .expect("the Worker directory");
    std::fs::write(&worker_token, "old-worker-token").expect("a Worker token");

    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Restore Me")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let deleted = fixture
        ._running
        .hosting
        .cp
        .store()
        .deleted_spaces()
        .await
        .expect("deleted Spaces");
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].id, space_id);
    assert_eq!(deleted[0].address, address);
    assert!(deleted[0].deleted_at.is_some());

    let restore_path = format!("/api/host/admin/spaces/{id}/restore");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&owner_cookie), json!({}))
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "a non-Operator cannot restore a Space"
    );
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, None, json!({}))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let no_origin = fixture
        .client
        .post(format!("{}{restore_path}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("a response");
    assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);

    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        fixture
            ._running
            .hosting
            .spaces
            .read()
            .await
            .get(&space_id)
            .is_none(),
        "restoring must not start a runtime"
    );
    assert!(!worker_token.exists(), "old Worker tokens are removed");
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .sealed_address(address)
            .await
            .expect("the retained address reservation")
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&owner_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner's Spaces");
    assert!(
        listed["spaces"]
            .as_array()
            .expect("Spaces")
            .iter()
            .any(|space| space["id"] == json!(id) && space["status"] == json!("active"))
    );

    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
        "the old Space Session cookie is invalid"
    );
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .expect("a code");
    let old_handoff = fixture
        .get(&format!("/__auth?code={}", code.1), &space_host, None)
        .await;
    assert!(old_handoff.status().is_redirection());
    assert!(
        old_handoff
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap_or("").contains("neha_space_")),
        "the old handoff must not issue a Space cookie"
    );
    assert_eq!(
        fixture
            .lookup_space_invitation(&invitation_token)
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "the old invitation is invalid"
    );
    assert_eq!(
        fixture
            .get("/api/me", &other_host, Some(&other_cookie))
            .await
            .status(),
        StatusCode::OK,
        "another Space's credentials are untouched"
    );
    let (_host, new_cookie) = fixture.enter_space(&owner_cookie, id, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK,
        "the restored Space can be entered normally"
    );
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "an active Space cannot be restored again"
    );
}

#[tokio::test]
async fn expired_purged_and_active_spaces_cannot_be_restored() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let expired = fixture.create_space(&root_cookie, "Expired").await;
    let expired_id = expired["id"].as_str().expect("an expired Space id");
    assert_eq!(
        fixture
            .delete_space(&root_cookie, expired_id, "Expired")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(expired_id, old).await;
    let purged = fixture.create_space(&root_cookie, "Purged").await;
    let purged_id = purged["id"].as_str().expect("a purged Space id");
    assert_eq!(
        fixture
            .delete_space(&root_cookie, purged_id, "Purged")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    fixture.set_space_deleted_at(purged_id, old).await;
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("the purge");
    let active = fixture.create_space(&root_cookie, "Active").await;
    let active_id = active["id"].as_str().expect("an active Space id");

    for id in [expired_id, purged_id, active_id] {
        assert_eq!(
            fixture
                .post(
                    &format!("/api/host/admin/spaces/{id}/restore"),
                    DOMAIN,
                    Some(&root_cookie),
                    json!({})
                )
                .await
                .status(),
            StatusCode::NOT_FOUND,
            "{id} is not restorable"
        );
    }
}

#[tokio::test]
async fn a_failed_restore_cleanup_leaves_the_space_deleted_and_retryable() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Retry Restore").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    fixture.enter_space(&root_cookie, id, address).await;
    assert_eq!(
        fixture
            .delete_space(&root_cookie, id, "Retry Restore")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let path = fixture._running.hosting.space_path(space_id);
    {
        let database = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(&format!(
                "sqlite://{}",
                neha_space::home::Home::resolve(&path)
                    .unwrap()
                    .db_path()
                    .display()
            ))
            .await
            .expect("the Space database before restore");
        sqlx::query(
            "INSERT INTO computer_tokens (token_hash, computer_id, created_at) \
             VALUES (x'0102', 'old-computer', 0)",
        )
        .execute(&database)
        .await
        .expect("plant a Space credential");
        database.close().await;
    }
    let blocked_token = path.join("state/workers");
    std::fs::create_dir_all(blocked_token.parent().expect("the Worker directory"))
        .expect("the Worker directory");
    std::fs::write(&blocked_token, "blocked").expect("make legacy Worker import fail");
    let restore_path = format!("/api/host/admin/spaces/{id}/restore");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the Space")
            .expect("the retained row")
            .status,
        SpaceStatus::Deleted,
        "a credential cleanup failure must not activate the Space"
    );
    let database = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!(
            "sqlite://{}",
            neha_space::home::Home::resolve(&path)
                .unwrap()
                .db_path()
                .display()
        ))
        .await
        .expect("the Space database after credential cleanup");
    let computer_tokens: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM computer_tokens")
        .fetch_one(&database)
        .await
        .expect("the cleared Space Computer tokens");
    assert_eq!(
        computer_tokens, 0,
        "Space credentials are cleared before the failed Worker import is reported"
    );
    database.close().await;

    let backup_path = path.with_extension("restore-backup");
    std::fs::rename(&path, &backup_path).expect("move the Space directory aside");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "the Space directory must exist to restore"
    );
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().expect("an outside directory");
        std::os::unix::fs::symlink(outside.path(), &path).expect("the unsafe symlink");
        assert_eq!(
            fixture
                .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
                .await
                .status(),
            StatusCode::NOT_FOUND,
            "a symlink is not a Space directory"
        );
        std::fs::remove_file(&path).expect("remove the unsafe symlink");
    }
    std::fs::rename(&backup_path, &path).expect("repair the Space directory");
    std::fs::remove_file(&blocked_token).expect("repair legacy Worker import");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "the same restore succeeds after the path is repaired"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_db_directory_is_rejected_before_legacy_rename() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Unsafe Restore").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    fixture.enter_space(&root_cookie, id, address).await;
    assert_eq!(
        fixture
            .delete_space(&root_cookie, id, "Unsafe Restore")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    let path = fixture._running.hosting.space_path(space_id);
    let database = path.join("db");
    let saved_database = path.join("db.saved");
    std::fs::rename(&database, &saved_database).expect("move the real database aside");
    let outside = tempfile::tempdir().expect("an outside database directory");
    for name in ["neha-1.sqlite3", "neha-1.sqlite3-wal", "neha-1.sqlite3-shm"] {
        std::fs::write(outside.path().join(name), name.as_bytes()).expect("outside database file");
    }
    std::os::unix::fs::symlink(outside.path(), &database).expect("the unsafe db symlink");

    let restore_path = format!("/api/host/admin/spaces/{id}/restore");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the Space")
            .expect("the retained row")
            .status,
        SpaceStatus::Deleted
    );
    for name in ["neha-1.sqlite3", "neha-1.sqlite3-wal", "neha-1.sqlite3-shm"] {
        assert_eq!(
            std::fs::read(outside.path().join(name)).unwrap(),
            name.as_bytes(),
            "the outside file is unchanged"
        );
    }
    for name in ["neha.sqlite3", "neha.sqlite3-wal", "neha.sqlite3-shm"] {
        assert!(
            !outside.path().join(name).exists(),
            "legacy rename must not touch the symlink target"
        );
    }

    std::fs::remove_file(&database).expect("remove the unsafe db symlink");
    std::fs::rename(&saved_database, &database).expect("restore the real database directory");
}

#[tokio::test]
async fn releasing_an_address_never_reuses_one_still_owned_by_a_space_row() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (owner, owner_cookie) = fixture.account_cookie("release-owner@example.com", 3).await;
    let retained = fixture
        .create_space(&owner_cookie, "Retained Address")
        .await;
    let retained_id = retained["id"].as_str().expect("a retained Space id");
    let retained_address = retained["address"].as_str().expect("a retained address");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, retained_id, "Retained Address")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let release = |address: &str| json!({"address": address});
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&owner_cookie),
                release(retained_address)
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release(retained_address)
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        !fixture
            ._running
            .hosting
            .cp
            .store()
            .address_free(retained_address)
            .await
            .expect("the address"),
        "the Space row still owns the address"
    );
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Too Early", retained_address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/admin/spaces/{retained_id}/restore"),
                DOMAIN,
                Some(&root_cookie),
                json!({})
            )
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "releasing the reservation does not prevent restoring its Space"
    );
    fixture
        .enter_space(&owner_cookie, retained_id, retained_address)
        .await;

    let purged = fixture.create_space(&owner_cookie, "Purged Address").await;
    let purged_id = purged["id"].as_str().expect("a purged Space id");
    let purged_address = purged["address"].as_str().expect("a purged address");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, purged_id, "Purged Address")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(purged_id, old).await;
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("the purge");
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Before Release", purged_address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release(purged_address)
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let reused = fixture
        .create_space_with_address(&owner_cookie, "After Release", purged_address)
        .await;
    assert_eq!(reused.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release(purged_address)
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release("missing")
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release("not a domain label!")
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .active_owned(owner.id)
            .await
            .expect("the Owner's usage"),
        2
    );
}

#[tokio::test]
async fn purging_a_deleted_space_removes_its_directory_but_keeps_its_address_sealed() {
    let fixture = Fixture::start().await;
    let (owner, owner_cookie) = fixture.account_cookie("purge-owner@example.com", 1).await;
    let space = fixture.create_space(&owner_cookie, "Cold Space").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Cold Space")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let path = fixture._running.hosting.space_path(space_id);
    assert!(path.is_dir());
    assert!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the immediate sweep")
            .is_empty()
    );
    assert!(path.is_dir(), "a new deletion is retained for seven days");

    let expired = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(id, expired).await;

    assert_eq!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the expired sweep"),
        [(space_id, address.to_owned())]
    );
    assert!(!path.exists());
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the purged Space")
            .is_none()
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .sealed_address(address)
            .await
            .expect("the permanent address reservation")
    );
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Reused", address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .active_owned(owner.id)
            .await
            .expect("the unused quota"),
        0
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_purge_keeps_the_row_and_retries_after_the_path_is_repaired() {
    let fixture = Fixture::start().await;
    let (_owner, owner_cookie) = fixture.account_cookie("retry-owner@example.com", 1).await;
    let space = fixture.create_space(&owner_cookie, "Retry Purge").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Retry Purge")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let expired = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(id, expired).await;

    let path = fixture._running.hosting.space_path(space_id);
    let backup = path.with_extension("backup");
    let outside = tempfile::tempdir().expect("an outside directory");
    let marker = outside.path().join("keep");
    std::fs::write(&marker, b"keep").expect("the outside marker");
    std::fs::rename(&path, &backup).expect("move the cold directory aside");
    std::os::unix::fs::symlink(outside.path(), &path).expect("the unsafe symlink");

    assert!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the refused sweep")
            .is_empty()
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the retained Space")
            .is_some(),
        "a directory failure must not delete the row"
    );
    assert!(path.is_symlink());
    assert!(marker.exists(), "the symlink target must not be removed");

    std::fs::remove_file(&path).expect("remove the unsafe symlink");
    std::fs::remove_dir_all(&backup).expect("remove the cold directory");
    assert_eq!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the retry"),
        [(space_id, address.to_owned())]
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .expect("the purged Space")
            .is_none()
    );
    assert!(marker.exists());
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .sealed_address(address)
            .await
            .expect("the permanent address reservation")
    );
}

#[tokio::test]
async fn a_failed_database_purge_has_already_removed_public_page_snapshots() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Public Purge").await;
    let id: Id = serde_json::from_value(space["id"].clone()).unwrap();
    let address = space["address"].as_str().unwrap().to_owned();
    let blobs = neha_blob::blobs::Blobs::open(
        &fixture._running.hosting.space_path(id).join("blobs"),
        &Storage::Local,
    )
    .unwrap();
    let hash = neha::blob::digest(b"public snapshot");
    blobs
        .put_public_page(&hash, bytes::Bytes::from_static(b"public snapshot"))
        .await
        .unwrap();
    let template_hash = neha::blob::digest(b"public template snapshot");
    blobs
        .put_public_template(&template_hash, b"public template snapshot")
        .await
        .unwrap();
    let file_hash = blobs.put_slice(b"ordinary File").await.unwrap();
    assert_eq!(
        fixture
            .delete_space(&root_cookie, &id.to_string(), "Public Purge")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(&id.to_string(), old).await;
    crate::runtime::fail_next_database_purge_for_test(id);

    assert!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        blobs.get_public_page(&hash).await.unwrap().is_none(),
        "public snapshots are removed before the database purge can fail"
    );
    assert!(
        blobs
            .get_public_template(&template_hash)
            .await
            .unwrap()
            .is_none(),
        "public template snapshots are removed before the database purge can fail"
    );
    assert!(
        !blobs.get(&file_hash).await.unwrap().is_empty(),
        "the full File purge still follows the database purge"
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(id)
            .await
            .unwrap()
            .is_some()
    );

    assert_eq!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .unwrap(),
        vec![(id, address)]
    );
    assert!(blobs.get_public_page(&hash).await.unwrap().is_none());
    assert!(
        blobs
            .get_public_template(&template_hash)
            .await
            .unwrap()
            .is_none()
    );
    assert!(blobs.get(&file_hash).await.is_err());
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!fixture._running.hosting.space_path(id).exists());
    fixture._running.shutdown().await;
}

#[test]
fn expired_space_purge_removes_only_its_s3_objects() {
    struct UploadedSpace {
        id: Id,
        address: String,
        host: String,
        cookie: String,
    }

    neha_blob::blobs::test_s3::block_on(async {
        let Some(storage) = neha_blob::blobs::test_s3::storage() else {
            return;
        };
        let fixture = Fixture::builder()
            .storage(Storage::S3(storage.clone()))
            .start()
            .await;
        let root_cookie = fixture.set_up().await;
        let bytes = b"the same bytes in both Spaces";
        let digest = neha::blob::digest(bytes);
        let mut expected = Vec::new();
        let mut uploaded = Vec::new();

        for name in ["Purge Me", "Keep Me"] {
            let space = fixture.create_space(&root_cookie, name).await;
            let id: Id = serde_json::from_value(space["id"].clone()).unwrap();
            let address = space["address"].as_str().unwrap();
            let (host, cookie) = fixture
                .enter_space(&root_cookie, &id.to_string(), address)
                .await;
            let server = fixture
                ._running
                .hosting
                .spaces
                .read()
                .await
                .get(&id)
                .cloned()
                .expect("the Space is open")
                .server
                .clone();
            let owner = server
                .identity
                .owner_account()
                .await
                .unwrap()
                .expect("the delegated Owner");
            let created = execute_test_command(
                &server,
                &owner,
                CommandCall::BotCreate(neha::surface::BotCreate {
                    description: None,
                    name: "Uploader".to_owned(),
                    computer: None,
                    thinking: None,
                    model: None,
                    picture: None,
                    instructions: None,
                }),
            )
            .await
            .expect("the Bot");
            let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
            let response = fixture
                .client
                .post(format!("{}/api/chats/{chat}/files", fixture.base))
                .query(&[("name", "same.txt"), ("media_type", "text/plain")])
                .header(reqwest::header::HOST, &host)
                .header(reqwest::header::COOKIE, &cookie)
                .header(reqwest::header::CONTENT_TYPE, "text/plain")
                .body(bytes.to_vec())
                .send()
                .await
                .expect("the upload response");
            assert_eq!(response.status(), StatusCode::OK, "{name}");
            expected.push((
                format!("spaces/{id}/{}/{}", &digest[..2], digest),
                bytes.len() as u64,
            ));
            uploaded.push(UploadedSpace {
                id,
                address: address.to_owned(),
                host,
                cookie,
            });
        }
        expected.sort();
        assert_eq!(neha_blob::blobs::test_s3::objects(&storage).await, expected);

        let first = &uploaded[0];
        let second = &uploaded[1];
        assert_eq!(
            fixture
                .delete_space(&root_cookie, &first.id.to_string(), "Purge Me")
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            neha_blob::blobs::test_s3::objects(&storage).await,
            expected,
            "cold retention keeps the deleted Space's objects"
        );
        assert!(
            fixture
                ._running
                .hosting
                .purge_expired_spaces()
                .await
                .expect("a purge before the retention ends")
                .is_empty()
        );
        assert_eq!(
            neha_blob::blobs::test_s3::objects(&storage).await,
            expected,
            "a purge before the retention ends keeps the objects"
        );
        let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
        fixture
            .set_space_deleted_at(&first.id.to_string(), old)
            .await;

        let purged = fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the expired Space purge");
        assert_eq!(purged, vec![(first.id, first.address.clone())]);
        let remaining = vec![(
            format!("spaces/{}/{}/{}", second.id, &digest[..2], digest),
            bytes.len() as u64,
        )];
        assert_eq!(
            neha_blob::blobs::test_s3::objects(&storage).await,
            remaining
        );
        assert!(
            fixture
                ._running
                .hosting
                .cp
                .store()
                .space(first.id)
                .await
                .expect("the purged Space")
                .is_none()
        );
        assert_eq!(
            fixture
                ._running
                .hosting
                .cp
                .store()
                .space(second.id)
                .await
                .expect("the retained Space")
                .expect("the active row")
                .status,
            SpaceStatus::Active
        );
        assert!(!fixture._running.hosting.space_path(first.id).exists());
        assert!(fixture._running.hosting.space_path(second.id).is_dir());
        assert_eq!(
            fixture
                .get("/api/me", &second.host, Some(&second.cookie))
                .await
                .status(),
            StatusCode::OK
        );
        assert!(
            fixture
                ._running
                .hosting
                .purge_expired_spaces()
                .await
                .expect("the repeated purge")
                .is_empty()
        );
        assert_eq!(
            neha_blob::blobs::test_s3::objects(&storage).await,
            remaining
        );
        fixture._running.shutdown().await;
    });
}

#[test]
fn s3_purge_failure_retains_the_row_and_recovers_after_restart() {
    neha_blob::blobs::test_s3::block_on(async {
        let Some(storage) = neha_blob::blobs::test_s3::storage() else {
            return;
        };
        let mut unavailable = storage.clone();
        unavailable.endpoint = "http://127.0.0.1:1".to_owned();
        let fixture = Fixture::builder()
            .storage(Storage::S3(unavailable))
            .start()
            .await;
        let root_cookie = fixture.set_up().await;
        let space = fixture.create_space(&root_cookie, "Retry Purge").await;
        let id: Id = serde_json::from_value(space["id"].clone()).unwrap();
        let path = fixture._running.hosting.space_path(id);
        assert!(path.is_dir());
        let digest = neha::blob::digest(b"retained");
        neha_blob::blobs::test_s3::write_object(&storage.for_space(id), &digest, b"retained").await;
        let expected = [(format!("spaces/{id}/{}/{}", &digest[..2], digest), 8)];
        assert_eq!(neha_blob::blobs::test_s3::objects(&storage).await, expected);

        assert_eq!(
            fixture
                .delete_space(&root_cookie, &id.to_string(), "Retry Purge")
                .await
                .status(),
            StatusCode::NO_CONTENT
        );
        let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
        fixture.set_space_deleted_at(&id.to_string(), old).await;
        assert!(
            fixture
                ._running
                .hosting
                .purge_expired_spaces()
                .await
                .expect("the failed purge")
                .is_empty()
        );
        assert_eq!(
            fixture
                ._running
                .hosting
                .cp
                .store()
                .space(id)
                .await
                .expect("the retained Space")
                .expect("the row remains for retry")
                .status,
            SpaceStatus::Deleted
        );
        assert!(path.is_dir(), "the directory remains for the retry");
        assert_eq!(neha_blob::blobs::test_s3::objects(&storage).await, expected);

        let root = fixture._directory.path().to_path_buf();
        fixture._running.shutdown().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let recovered = Hosting::start(
            Config {
                root: root.clone(),
                storage: Storage::S3(storage.clone()),
                domain: DOMAIN.to_owned(),
                origin: ORIGIN.to_owned(),
                external_origin: None,
                ui: Some(root.join("ui")),
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            listener,
        )
        .await
        .expect("the deployment recovers");
        // Starting Hosting awaits its first maintenance round; a later round
        // must also be a no-op after that retry has finished.
        recovered
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the recovered purge");
        assert!(
            recovered
                .hosting
                .cp
                .store()
                .space(id)
                .await
                .expect("the recovered Space")
                .is_none()
        );
        assert!(!path.exists(), "the recovered purge removes the directory");
        assert!(
            neha_blob::blobs::test_s3::objects(&storage)
                .await
                .is_empty()
        );
        recovered.shutdown().await;
    });
}

#[tokio::test]
async fn host_spaces_batch_syncs_only_drifted_spaces_and_skips_watermark_clean_spaces() {
    use sqlx::{Connection as _, SqliteConnection};

    let fixture = Fixture::start().await;
    let owner_cookie = fixture.set_up().await;
    let alpha = fixture.create_space(&owner_cookie, "Alpha").await;
    let beta = fixture.create_space(&owner_cookie, "Beta").await;
    let alpha_id: Id = serde_json::from_value(alpha["id"].clone()).unwrap();
    let beta_id: Id = serde_json::from_value(beta["id"].clone()).unwrap();
    let beta_address = beta["address"].as_str().unwrap();

    // Invite a second member into Beta so we can promote Bob in Beta to create drift.
    let beta_invite = fixture
        .create_space_invitation(&owner_cookie, &beta_id.to_string())
        .await;
    let beta_token = space_invitation_token(&beta_invite);
    let registered = fixture
        .register_space_invitation(
            &beta_token,
            "bob@example.com",
            "Bob",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let member_cookie = session_cookie(&registered, "__Host-neha_host");
    let _ = fixture
        .enter_space(&member_cookie, &beta_id.to_string(), beta_address)
        .await;
    let beta_server = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&beta_id)
        .cloned()
        .expect("open Beta runtime")
        .server
        .clone();
    let beta_owner_local = beta_server
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("Beta local owner");
    let member_account = fixture
        ._running
        .hosting
        .cp
        .store()
        .account_by_email("bob@example.com")
        .await
        .unwrap()
        .expect("Bob host account")
        .0;
    let beta_member_local = beta_server
        .identity
        .delegated_account(
            neha_space::server::DELEGATED_ISSUER,
            &fixture
                ._running
                .hosting
                .cp
                .subject(beta_id, member_account.id),
        )
        .await
        .unwrap()
        .expect("Bob local account");

    // Baseline sync both Spaces so both have persisted `directory_synced_seq`.
    fixture
        ._running
        .hosting
        .sync_space_id(alpha_id)
        .await
        .expect("alpha baseline sync");
    fixture
        ._running
        .hosting
        .sync_space_id(beta_id)
        .await
        .expect("beta baseline sync");
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(alpha_id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq
            .is_some()
    );
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space(beta_id)
            .await
            .unwrap()
            .unwrap()
            .directory_synced_seq
            .is_some()
    );

    // Drift ONLY Beta by promoting Bob while directory sync fails once (simulating crash).
    crate::runtime::test_support::fail_next_directory_sync_for_test(beta_id);
    let err = execute_test_command(
        &beta_server,
        &beta_owner_local,
        CommandCall::UserSetRole {
            user: beta_member_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .expect_err("simulated Beta sync failure");
    assert_eq!(err.test_code(), neha::error::ErrorCode::Unavailable);

    // Track per-Space writes on the Host DB.
    let host_db = fixture
        ._running
        .hosting
        .cp
        .root()
        .join("host")
        .join(neha_host::store::DATABASE_FILE);
    let mut host_conn = SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new().filename(&host_db),
    )
    .await
    .unwrap();
    for stmt in [
        "CREATE TABLE _batch_writes (space_id TEXT NOT NULL, tbl TEXT NOT NULL)",
        "CREATE TRIGGER _tr_batch_spaces_u AFTER UPDATE ON host_spaces BEGIN INSERT INTO _batch_writes VALUES (NEW.id, 'host_spaces'); END",
        "CREATE TRIGGER _tr_batch_members_i AFTER INSERT ON space_members BEGIN INSERT INTO _batch_writes VALUES (NEW.space_id, 'space_members'); END",
        "CREATE TRIGGER _tr_batch_members_u AFTER UPDATE ON space_members BEGIN INSERT INTO _batch_writes VALUES (NEW.space_id, 'space_members'); END",
    ] {
        sqlx::query(stmt).execute(&mut host_conn).await.unwrap();
    }

    // 1. `GET /api/host/spaces` reconciles ONLY drifted Beta and leaves clean Alpha untouched.
    let resp = fixture
        .get("/api/host/spaces", DOMAIN, Some(&owner_cookie))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.expect("spaces JSON");
    let listed = body["spaces"].as_array().expect("spaces array");
    assert_eq!(listed.len(), 2);
    // Internal watermark must not leak in public JSON.
    for entry in listed {
        assert!(entry.get("directory_synced_seq").is_none());
    }
    let writes: Vec<(String, String)> =
        sqlx::query_as("SELECT space_id, tbl FROM _batch_writes ORDER BY tbl")
            .fetch_all(&mut host_conn)
            .await
            .unwrap();
    assert_eq!(
        writes,
        vec![
            (beta_id.to_string(), "host_spaces".to_owned()),
            (beta_id.to_string(), "space_members".to_owned()),
        ],
        "batch sync must touch only drifted Beta and zero rows for clean Alpha"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(beta_id, member_account.id)
            .await
            .unwrap()
            .as_deref(),
        Some("admin")
    );

    // 2. Repeated `GET /api/host/spaces` with both Spaces clean performs ZERO Host DB writes.
    sqlx::query("DELETE FROM _batch_writes")
        .execute(&mut host_conn)
        .await
        .unwrap();
    let resp = fixture
        .get("/api/host/spaces", DOMAIN, Some(&owner_cookie))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let writes_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _batch_writes")
        .fetch_one(&mut host_conn)
        .await
        .unwrap();
    assert_eq!(
        writes_after, 0,
        "steady-state GET /api/host/spaces must perform zero Host DB writes"
    );
}

/// A Standalone stop has no successor Owner, so its drain must stop external
/// Hosted Workers; a Cluster handoff must leave them to the Pod that takes over.
#[tokio::test]
async fn a_standalone_drain_stops_hosted_workers_and_a_handoff_leaves_them() {
    use crate::runtime::SpaceDrain;

    let stops = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&stops);
    let supervisor = Router::new()
        .route(
            "/v1/workers",
            post(|Json(_body): Json<Value>| async { Json(json!({"container": "fake-worker"})) }),
        )
        .route(
            "/v1/workers/{computer}/stop",
            post(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded.lock().unwrap().push(computer);
                        StatusCode::NO_CONTENT
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Supervisor listener");
    let address = listener.local_addr().expect("an address");
    tokio::spawn(axum::serve(listener, supervisor).into_future());

    // Keep both synthetic Workers away from the manager's idle stop, so only
    // the Standalone drain can record a stop during this test.
    let config = neha_supervisor_client::WorkerConfig::for_test(
        format!("http://{address}"),
        "supervisor-token",
        false,
        Duration::from_secs(3_600),
    );
    let fixture = Fixture::builder().worker_config(config).start().await;
    let account = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account("worker-drain@example.com", "Worker", "hash", false, 10)
        .await
        .expect("an account");
    let hosting = Arc::clone(&fixture._running.hosting);
    let hosted_computer = |runtime: &crate::runtime::SpaceRuntime| {
        let computer = Id::new();
        runtime
            .server
            .state
            .write()
            .expect("state lock")
            .computers
            .insert(
                computer,
                neha_record::state::ComputerView {
                    id: computer,
                    owner: account.id,
                    kind: "hosted".to_owned(),
                    online: false,
                    working_dir: format!("workspaces/{computer}"),
                    name: "Worker".to_owned(),
                    home_bots: Vec::new(),
                    granted_bots: Vec::new(),
                    sharing: neha::record::ComputerSharing::Exclusive,
                    space: true,
                    paired: None,
                    screen: false,
                    supports_local_viewing: false,
                    supports_local_control: false,
                    screen_viewers: None,
                    app_control: false,
                    permissions: vec![],
                    mcp_servers: None,
                    mcp_error: None,
                    asleep: true,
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
                    path_style: Default::default(),
                    sandboxed: None,
                    ssh: None,
                    ssh_status: None,
                    screen_geometry: None,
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
                },
            );
        // A running Hosted Computer has an online channel and an Awake phase.
        // The background Worker manager adopts an online Worker and keeps it
        // Awake; an offline one with no demand is reset to Asleep before the
        // drain inspects it.
        let (frames, outgoing) = tokio::sync::mpsc::channel(1);
        let link = neha_space::server::test_support::links(&runtime.server).connect(
            computer,
            frames,
            neha_space::computer_link::AccessCapabilities::SUPPORTED,
        );
        neha_space::server::test_support::worker_runtime(&runtime.server)
            .expect("the Space runs workers")
            .set_phase(computer, neha_space::workers::WorkerPhase::Awake);
        (computer, link, outgoing)
    };

    // A Standalone stop: the local process is going away, so its workers stop.
    let restart = hosting
        .create_space(&account, "Restart Drain", None)
        .await
        .expect("a Space");
    let restart_runtime = hosting
        .spaces
        .read()
        .await
        .get(&restart.id)
        .cloned()
        .expect("the open Space");
    let (restart_computer, _restart_link, _restart_outgoing) = hosted_computer(&restart_runtime);
    hosting
        .drain_space(
            restart.id,
            Some(SpaceDrain::restart(Duration::from_millis(50))),
        )
        .await;
    assert!(
        stops
            .lock()
            .expect("stop calls")
            .contains(&restart_computer.to_string()),
        "a Standalone drain stops its Hosted Worker"
    );

    // A Cluster handoff: the successor Owner keeps running the same Worker.
    let handoff = hosting
        .create_space(&account, "Handoff Drain", None)
        .await
        .expect("a second Space");
    let handoff_runtime = hosting
        .spaces
        .read()
        .await
        .get(&handoff.id)
        .cloned()
        .expect("the open second Space");
    let (handoff_computer, _handoff_link, _handoff_outgoing) = hosted_computer(&handoff_runtime);
    hosting
        .drain_space(
            handoff.id,
            Some(SpaceDrain::handoff(Duration::from_millis(50))),
        )
        .await;
    assert!(
        !stops
            .lock()
            .expect("stop calls")
            .contains(&handoff_computer.to_string()),
        "a Cluster handoff leaves its Hosted Worker to the new Owner"
    );
}

#[tokio::test]
async fn hosted_control_routes_answer_a_refused_space_store_with_503() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Refused control").await;
    let space_id: Id = serde_json::from_value(space["id"].clone()).expect("a Space id");
    let address = space["address"].as_str().expect("an address");
    fixture
        .enter_space(&root_cookie, &space_id.to_string(), address)
        .await;

    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    fixture
        ._running
        .hosting
        .cp
        .store()
        .ensure_space_member(space_id, member.id, "member")
        .await
        .expect("a Member row");
    fixture._running.hosting.stop_space_runtime(space_id).await;
    let database = fixture
        ._running
        .hosting
        .space_path(space_id)
        .join("db")
        .join("neha.sqlite3");
    neha_record_sql::store::sqlite::refuse_open_for_test(&database)
        .await
        .expect("the Space store refuses the next open");

    let enter = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/enter"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    let enter_status = enter.status();
    let enter_body = enter.text().await.expect("the enter refusal");
    assert_eq!(
        enter_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{enter_body}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&enter_body).expect("the enter refusal JSON")["code"],
        json!("space_store_refused")
    );

    let impact = fixture
        .get(
            &format!("/api/host/spaces/{space_id}/leave-impact"),
            DOMAIN,
            Some(&member_cookie),
        )
        .await;
    let impact_status = impact.status();
    let impact_body = impact.text().await.expect("the impact refusal");
    assert_eq!(
        impact_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{impact_body}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&impact_body).expect("the impact refusal JSON")["code"],
        json!("space_store_refused")
    );

    let leave = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    let leave_status = leave.status();
    let leave_body = leave.text().await.expect("the leave refusal");
    assert_eq!(
        leave_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{leave_body}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&leave_body).expect("the leave refusal JSON")["code"],
        json!("space_store_refused")
    );

    let remove = fixture
        .remove_space_member(&root_cookie, &space_id.to_string(), member.id)
        .await;
    assert_eq!(remove.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        remove
            .json::<Value>()
            .await
            .expect("the remove refusal JSON")["code"],
        json!("space_store_refused")
    );

    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_membership_exists(space_id, member.id)
            .await
            .expect("the membership query"),
        "a refused Space store must leave Membership intact"
    );
}

#[tokio::test]
async fn unfreezing_a_refused_space_store_answers_503_and_stays_disabled() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Refused unfreeze").await;
    let space_id: Id = serde_json::from_value(space["id"].clone()).expect("a Space id");
    let address = space["address"].as_str().expect("an address");
    fixture
        .enter_space(&root_cookie, &space_id.to_string(), address)
        .await;

    let admin_path = format!("/api/host/admin/spaces/{space_id}");
    let frozen = fixture
        .patch(
            &admin_path,
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(frozen.status(), StatusCode::OK);
    let database = fixture
        ._running
        .hosting
        .space_path(space_id)
        .join("db")
        .join("neha.sqlite3");
    neha_record_sql::store::sqlite::refuse_open_for_test(&database)
        .await
        .expect("the Space store refuses the next open");

    let unfreeze = fixture
        .patch(
            &admin_path,
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(unfreeze.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        unfreeze
            .json::<Value>()
            .await
            .expect("the unfreeze refusal")["code"],
        json!("space_store_refused")
    );
    let row = fixture
        ._running
        .hosting
        .cp
        .store()
        .space(space_id)
        .await
        .expect("the Space row")
        .expect("the retained row");
    assert_eq!(row.status, SpaceStatus::Disabled);
}
