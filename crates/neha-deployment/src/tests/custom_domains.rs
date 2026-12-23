//! End-to-end tests for optional per-Space custom domains
//! (`NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=0|1`), including fail-fast startup guards,
//! single authoritative origin routing, runtime eviction on domain changes,
//! mutual attestation, and single-Space to multi-Space migration.

use super::*;

async fn start_fixture_in_dir(
    root: &std::path::Path,
    domain: &str,
    multi_space: bool,
    allow_custom_space_domains: bool,
) -> Result<(String, RunningHosting), neha_host::HostingError> {
    let ui = root.join("ui");
    std::fs::create_dir_all(ui.join("assets")).expect("ui assets dir");
    std::fs::write(
        ui.join("index.html"),
        format!(
            "<!doctype html><title>Neha</title><meta name=\"neha-build\" content=\"{CLIENT_RELEASE}\">"
        ),
    )
    .expect("index.html");
    std::fs::write(
        ui.join("console.html"),
        "<!doctype html><html class=\"console-page\"><title>Neha Console</title></html>",
    )
    .expect("console.html");
    std::fs::write(ui.join("assets/app.js"), "console.log('neha')").expect("app.js");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let origin = format!("https://{domain}");
    let config = Config {
        root: root.to_path_buf(),
        storage: Storage::Local,
        domain: domain.to_owned(),
        origin,
        external_origin: None,
        ui: Some(ui),
        multi_space,
        worker_config: None,
        mailer: None,
    };
    let policy = neha_space::config::DeploymentPolicy::resolve(
        neha_space::config::DeploymentMode::Standalone,
        multi_space,
        multi_space.then_some(domain),
        false,
        false,
        None,
    )
    .expect("a valid policy")
    .with_custom_space_domains(allow_custom_space_domains);

    let plan = neha_space::DeploymentPlan {
        deployment: neha_space::config::DeploymentMode::Standalone,
        policy,
        proxy: neha_net::proxy::ProxyConfig::standalone_for_test(),
        storage: Storage::Local,
        database: neha_space::DatabasePlan::Sqlite,
        kek: None,
        workers: neha_space::WorkerPlan::LocalOnly,
        containerized: false,
        passivation_idle: Duration::from_secs(300),
        gateway_url: None,
        default_local_space_name: None,
    };
    let running = Hosting::start_with_plan(config, plan, listener, neha_host::Role::All).await?;
    Ok((base, running))
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .expect("http client")
}

async fn setup_operator(
    client: &reqwest::Client,
    base: &str,
    root: &std::path::Path,
    domain: &str,
    email: &str,
) -> String {
    let token = std::fs::read_to_string(root.join("host/operator-token"))
        .expect("operator setup token")
        .trim()
        .to_owned();
    let origin = format!("https://{domain}");
    let response = client
        .post(format!("{base}/api/host/setup"))
        .header(reqwest::header::HOST, domain)
        .header(reqwest::header::ORIGIN, &origin)
        .json(&json!({
            "token": token,
            "email": email,
            "display_name": "Operator",
            "password": "operator-password-123",
        }))
        .send()
        .await
        .expect("setup response");
    assert_eq!(response.status(), StatusCode::OK);
    session_cookie(&response, "__Host-neha_host")
}

async fn enter_and_authenticate(
    client: &reqwest::Client,
    base: &str,
    root_domain: &str,
    root_cookie: &str,
    space_id: &str,
    expected_host: &str,
) -> (String, Vec<String>) {
    let root_origin = format!("https://{root_domain}");
    let entered = client
        .post(format!("{base}/api/host/spaces/{space_id}/enter"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, root_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("enter response");
    assert_eq!(entered.status(), StatusCode::OK);
    let body: Value = entered.json().await.expect("enter json");
    let url = body["url"].as_str().expect("handoff url");
    assert!(
        url.starts_with(&format!("https://{expected_host}/__auth?code=")),
        "expected handoff on {expected_host}, got {url}"
    );
    let path_and_query = url
        .strip_prefix(&format!("https://{expected_host}"))
        .expect("path and query");
    let auth = client
        .get(format!("{base}{path_and_query}"))
        .header(reqwest::header::HOST, expected_host)
        .header(reqwest::header::REFERER, &root_origin)
        .send()
        .await
        .expect("handoff response");
    assert!(
        auth.status().is_redirection(),
        "handoff status: {}",
        auth.status()
    );
    let set_cookies: Vec<String> = auth
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    let cookie_name = format!("__Host-neha_space_{space_id}");
    let space_cookie = session_cookie(&auth, &cookie_name);
    (space_cookie, set_cookies)
}

#[tokio::test]
async fn custom_space_domains_are_disabled_by_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root_domain = "neha.qa.17usoft.com";
    let (base, running) = start_fixture_in_dir(dir.path(), root_domain, true, false)
        .await
        .expect("starts");
    let client = http_client();
    let cookie = setup_operator(&client, &base, dir.path(), root_domain, "op@example.com").await;

    let cfg: Value = client
        .get(format!("{base}/api/host/config"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .expect("config")
        .json()
        .await
        .expect("config json");
    assert_eq!(cfg["allow_custom_space_domains"], json!(false));

    let sys: Value = client
        .get(format!("{base}/api/host/admin/system"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .expect("system")
        .json()
        .await
        .expect("system json");
    assert_eq!(sys["allow_custom_space_domains"], json!(false));

    // Creating a Space with custom_host is refused when the toggle is off.
    let refused = client
        .post(format!("{base}/api/host/spaces"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, format!("https://{root_domain}"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({
            "name": "Travel",
            "address": "travel",
            "custom_host": "neha-travel.qa.17usoft.com",
        }))
        .send()
        .await
        .expect("refused create");
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    // Attestation endpoint returns 404 when disabled.
    let probe = client
        .get(format!(
            "{base}/api/host/space-domain?host=neha-travel.qa.17usoft.com"
        ))
        .header(reqwest::header::HOST, root_domain)
        .send()
        .await
        .expect("probe");
    assert_eq!(probe.status(), StatusCode::NOT_FOUND);

    running.shutdown().await;
}

#[tokio::test]
async fn custom_space_domain_lifecycle_routing_eviction_and_fail_fast_guard() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root_domain = "neha.qa.17usoft.com";
    let root_origin = format!("https://{root_domain}");
    let (base, running) = start_fixture_in_dir(dir.path(), root_domain, true, true)
        .await
        .expect("starts");
    let client = http_client();
    let op_cookie = setup_operator(&client, &base, dir.path(), root_domain, "op@example.com").await;

    // Root session cookie uses SameSite=Lax when custom domains are enabled.
    let relogin = client
        .post(format!("{base}/api/host/login"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .json(&json!({
            "email": "op@example.com",
            "password": "operator-password-123",
        }))
        .send()
        .await
        .expect("relogin");
    assert_eq!(relogin.status(), StatusCode::OK);
    let root_set_cookie = relogin
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("root set-cookie");
    assert!(
        root_set_cookie.contains("SameSite=Lax"),
        "expected SameSite=Lax on root cookie: {root_set_cookie}"
    );

    // Non-operator cannot assign a custom domain.
    let member = running
        .hosting
        .cp
        .store()
        .create_local_account("member", "Member", "hash", false, 3)
        .await
        .expect("member");
    let member_token = running
        .hosting
        .cp
        .issue_host_session(member.id, "web", "Browser")
        .await
        .expect("member session");
    let member_cookie = format!("__Host-neha_host={member_token}");
    let member_create = client
        .post(format!("{base}/api/host/spaces"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &member_cookie)
        .json(&json!({
            "name": "Hijack",
            "address": "hijack",
            "custom_host": "neha-travel.qa.17usoft.com",
        }))
        .send()
        .await
        .expect("member create");
    assert_eq!(member_create.status(), StatusCode::FORBIDDEN);

    // Disjoint namespace: custom_host under NEHA_DOMAIN is rejected.
    let bad_ns = client
        .post(format!("{base}/api/host/spaces"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .json(&json!({
            "name": "Bad",
            "address": "bad",
            "custom_host": "sub.neha.qa.17usoft.com",
        }))
        .send()
        .await
        .expect("bad ns");
    assert_eq!(bad_ns.status(), StatusCode::BAD_REQUEST);

    // Operator creates Space with a custom domain.
    let created = client
        .post(format!("{base}/api/host/spaces"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .json(&json!({
            "name": "Travel",
            "address": "travel",
            "custom_host": "Neha-Travel.QA.17usoft.com",
        }))
        .send()
        .await
        .expect("create travel");
    assert_eq!(created.status(), StatusCode::OK);
    let created_json: Value = created.json().await.expect("created json");
    let space_id = created_json["space"]["id"]
        .as_str()
        .expect("space id")
        .to_owned();
    assert_eq!(
        created_json["space"]["custom_host"],
        json!("neha-travel.qa.17usoft.com")
    );

    // Directory listing and Admin listing both advertise the custom domain.
    let list_json: Value = client
        .get(format!("{base}/api/host/spaces"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::COOKIE, &op_cookie)
        .send()
        .await
        .expect("spaces list")
        .json()
        .await
        .expect("spaces list json");
    assert_eq!(
        list_json["spaces"][0]["url"],
        json!("https://neha-travel.qa.17usoft.com")
    );

    // Handoff + authenticated API work on the custom host with SameSite=Lax.
    let (space_cookie, set_cookies) = enter_and_authenticate(
        &client,
        &base,
        root_domain,
        &op_cookie,
        &space_id,
        "neha-travel.qa.17usoft.com",
    )
    .await;
    assert!(
        set_cookies
            .iter()
            .any(|c| c.contains("SameSite=Lax") && c.contains("__Host-neha_space_")),
        "expected SameSite=Lax Space cookie, got {set_cookies:?}"
    );
    let me = client
        .get(format!("{base}/api/me"))
        .header(reqwest::header::HOST, "neha-travel.qa.17usoft.com")
        .header(reqwest::header::COOKIE, &space_cookie)
        .send()
        .await
        .expect("me on custom host");
    assert_eq!(me.status(), StatusCode::OK);

    // Built-in subdomain stops serving while custom_host is active (404).
    let old_sub = client
        .get(format!("{base}/api/space/bootstrap"))
        .header(reqwest::header::HOST, "travel.neha.qa.17usoft.com")
        .send()
        .await
        .expect("old subdomain");
    assert_eq!(old_sub.status(), StatusCode::NOT_FOUND);

    // Mutual attestation endpoint confirms only the active custom host.
    let attested = client
        .get(format!(
            "{base}/api/host/space-domain?host=neha-travel.qa.17usoft.com"
        ))
        .header(reqwest::header::HOST, root_domain)
        .send()
        .await
        .expect("attestation");
    assert_eq!(attested.status(), StatusCode::NO_CONTENT);
    let unattested = client
        .get(format!(
            "{base}/api/host/space-domain?host=other.qa.17usoft.com"
        ))
        .header(reqwest::header::HOST, root_domain)
        .send()
        .await
        .expect("unattested");
    assert_eq!(unattested.status(), StatusCode::NOT_FOUND);

    // Duplicate custom_host on a second Space is rejected with 409 Conflict.
    let dup = client
        .post(format!("{base}/api/host/spaces"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .json(&json!({
            "name": "Duplicate",
            "address": "dup",
            "custom_host": "neha-travel.qa.17usoft.com",
        }))
        .send()
        .await
        .expect("dup");
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    // Runtime domain update evicts the running SpaceRuntime so the new host
    // serves immediately and the previous host returns 404.
    let updated = client
        .put(format!("{base}/api/host/admin/spaces/{space_id}/domain"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .json(&json!({ "custom_host": "neha-travel-v2.qa.17usoft.com" }))
        .send()
        .await
        .expect("update domain");
    assert_eq!(updated.status(), StatusCode::OK);
    let updated_json: Value = updated.json().await.expect("updated json");
    assert_eq!(
        updated_json["url"],
        json!("https://neha-travel-v2.qa.17usoft.com")
    );

    let old_custom = client
        .get(format!("{base}/api/space/bootstrap"))
        .header(reqwest::header::HOST, "neha-travel.qa.17usoft.com")
        .send()
        .await
        .expect("old custom");
    assert_eq!(old_custom.status(), StatusCode::NOT_FOUND);

    let (v2_cookie, _) = enter_and_authenticate(
        &client,
        &base,
        root_domain,
        &op_cookie,
        &space_id,
        "neha-travel-v2.qa.17usoft.com",
    )
    .await;
    let me_v2 = client
        .get(format!("{base}/api/me"))
        .header(reqwest::header::HOST, "neha-travel-v2.qa.17usoft.com")
        .header(reqwest::header::COOKIE, &v2_cookie)
        .send()
        .await
        .expect("me v2");
    assert_eq!(me_v2.status(), StatusCode::OK);

    // Explicit default HTTPS port routes and authenticates; trailing-dot FQDN
    // with port reaches the Space (403 from SpaceServer strict Host guard, not 404).
    let port_boot = client
        .get(format!("{base}/api/space/bootstrap"))
        .header(reqwest::header::HOST, "neha-travel-v2.qa.17usoft.com:443")
        .send()
        .await
        .expect("explicit port bootstrap");
    assert_eq!(port_boot.status(), StatusCode::OK);
    let fqdn_boot = client
        .get(format!("{base}/api/space/bootstrap"))
        .header(reqwest::header::HOST, "neha-travel-v2.qa.17usoft.com.:443")
        .send()
        .await
        .expect("fqdn bootstrap");
    assert_eq!(fqdn_boot.status(), StatusCode::FORBIDDEN);

    // Missing or typoed JSON fields on PUT /domain must be rejected (400/422)
    // rather than silently clearing a live custom domain.
    for bad_payload in [
        json!({}),
        json!({ "domain": "other.qa.17usoft.com" }),
        json!({ "custom_host": null, "extra": true }),
    ] {
        let bad = client
            .put(format!("{base}/api/host/admin/spaces/{space_id}/domain"))
            .header(reqwest::header::HOST, root_domain)
            .header(reqwest::header::ORIGIN, &root_origin)
            .header(reqwest::header::COOKIE, &op_cookie)
            .json(&bad_payload)
            .send()
            .await
            .expect("bad domain payload");
        assert!(
            bad.status() == StatusCode::BAD_REQUEST
                || bad.status() == StatusCode::UNPROCESSABLE_ENTITY,
            "expected 400/422 for {bad_payload}, got {}",
            bad.status()
        );
    }
    let still_live = client
        .get(format!("{base}/api/space/bootstrap"))
        .header(reqwest::header::HOST, "neha-travel-v2.qa.17usoft.com")
        .send()
        .await
        .expect("still live");
    assert_eq!(still_live.status(), StatusCode::OK);

    // Restarting with NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=0 while an active Space
    // still holds a custom domain refuses startup (fail-fast).
    running.shutdown().await;
    let err = match start_fixture_in_dir(dir.path(), root_domain, true, false).await {
        Ok(_) => panic!("startup must fail closed when custom domains exist but toggle is off"),
        Err(err) => err,
    };
    assert!(
        err.to_string()
            .contains("NEHA_ALLOW_CUSTOM_SPACE_DOMAINS=1"),
        "unexpected startup error: {err}"
    );

    // Soft-delete the Space while toggle is on, then restart with toggle OFF:
    // startup succeeds (only a deleted row holds custom_host), restoring while
    // custom_host is still set is refused, clearing custom_host while toggle is
    // off succeeds, and restore then succeeds onto the built-in subdomain.
    let (base2, running2) = start_fixture_in_dir(dir.path(), root_domain, true, true)
        .await
        .expect("restarts with toggle on");
    let deleted = client
        .post(format!("{base2}/api/host/spaces/{space_id}/delete"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .json(&json!({ "name": "Travel" }))
        .send()
        .await
        .expect("delete space");
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    running2.shutdown().await;

    let (base3, running3) = start_fixture_in_dir(dir.path(), root_domain, true, false)
        .await
        .expect("starts with toggle off when only deleted Space holds custom_host");
    let restore_refused = client
        .post(format!("{base3}/api/host/admin/spaces/{space_id}/restore"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .send()
        .await
        .expect("restore refused");
    assert_eq!(restore_refused.status(), StatusCode::BAD_REQUEST);

    // Setting a new custom domain while disabled stays forbidden, while clearing succeeds.
    let set_refused = client
        .put(format!("{base3}/api/host/admin/spaces/{space_id}/domain"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .json(&json!({ "custom_host": "neha-travel-v3.qa.17usoft.com" }))
        .send()
        .await
        .expect("set refused");
    assert_eq!(set_refused.status(), StatusCode::FORBIDDEN);

    let cleared = client
        .put(format!("{base3}/api/host/admin/spaces/{space_id}/domain"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .json(&json!({ "custom_host": null }))
        .send()
        .await
        .expect("clear domain while disabled");
    assert_eq!(cleared.status(), StatusCode::OK);

    let restored = client
        .post(format!("{base3}/api/host/admin/spaces/{space_id}/restore"))
        .header(reqwest::header::HOST, root_domain)
        .header(reqwest::header::ORIGIN, &root_origin)
        .header(reqwest::header::COOKIE, &op_cookie)
        .send()
        .await
        .expect("restore after clearing domain");
    assert_eq!(restored.status(), StatusCode::NO_CONTENT);

    let after_clear_custom = client
        .get(format!("{base3}/api/space/bootstrap"))
        .header(reqwest::header::HOST, "neha-travel-v2.qa.17usoft.com")
        .send()
        .await
        .expect("cleared custom host");
    assert_eq!(after_clear_custom.status(), StatusCode::NOT_FOUND);

    let after_clear_sub = client
        .get(format!("{base3}/api/space/bootstrap"))
        .header(reqwest::header::HOST, "travel.neha.qa.17usoft.com")
        .send()
        .await
        .expect("restored subdomain");
    assert_eq!(after_clear_sub.status(), StatusCode::OK);

    running3.shutdown().await;
}

#[tokio::test]
async fn single_space_migrates_in_place_to_multi_space_keeping_original_domain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let travel_domain = "neha-travel.qa.17usoft.com";
    let console_domain = "neha.qa.17usoft.com";
    let client = http_client();

    // Stage 1: run SingleOrigin on neha-travel.qa.17usoft.com and set up default Space.
    let (base1, running1) = start_fixture_in_dir(dir.path(), travel_domain, false, false)
        .await
        .expect("single-Space starts");
    let setup_url = running1.setup_url().expect("single-origin setup URL");
    let token = reqwest::Url::parse(setup_url)
        .expect("valid setup URL")
        .fragment()
        .expect("setup token fragment")
        .to_owned();
    let setup = client
        .post(format!("{base1}/api/host/setup"))
        .header(reqwest::header::HOST, travel_domain)
        .header(reqwest::header::ORIGIN, format!("https://{travel_domain}"))
        .json(&json!({
            "token": token,
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": "owner-password-123",
        }))
        .send()
        .await
        .expect("single setup");
    assert_eq!(setup.status(), StatusCode::OK);
    let default_space = running1
        .hosting
        .cp
        .store()
        .space_by_address("default")
        .await
        .expect("query default")
        .expect("default Space exists");
    running1.shutdown().await;

    // Stage 2: switch in place to Multi-Space with a new Console root domain
    // and bind the original `default` Space back to `neha-travel.qa.17usoft.com`.
    let (base2, running2) = start_fixture_in_dir(dir.path(), console_domain, true, true)
        .await
        .expect("multi-Space starts");
    let console_origin = format!("https://{console_domain}");
    let login = client
        .post(format!("{base2}/api/host/login"))
        .header(reqwest::header::HOST, console_domain)
        .header(reqwest::header::ORIGIN, &console_origin)
        .json(&json!({
            "email": "owner@example.com",
            "password": "owner-password-123",
        }))
        .send()
        .await
        .expect("login on new Console root");
    assert_eq!(login.status(), StatusCode::OK);
    let root_cookie = session_cookie(&login, "__Host-neha_host");

    let bound = client
        .put(format!(
            "{base2}/api/host/admin/spaces/{}/domain",
            default_space.id
        ))
        .header(reqwest::header::HOST, console_domain)
        .header(reqwest::header::ORIGIN, &console_origin)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({ "custom_host": travel_domain }))
        .send()
        .await
        .expect("bind default Space to original domain");
    assert_eq!(bound.status(), StatusCode::OK);

    // Original Space opens and serves on its original URL, while Console serves on the new root.
    let (space_cookie, _) = enter_and_authenticate(
        &client,
        &base2,
        console_domain,
        &root_cookie,
        &default_space.id.to_string(),
        travel_domain,
    )
    .await;
    let me = client
        .get(format!("{base2}/api/me"))
        .header(reqwest::header::HOST, travel_domain)
        .header(reqwest::header::COOKIE, &space_cookie)
        .send()
        .await
        .expect("me on preserved domain");
    assert_eq!(me.status(), StatusCode::OK);

    // Raise the migrated Operator's Space quota (SingleOrigin starts with quota 1)
    // and create a second Space on another custom domain in the same deployment.
    let raise_quota = client
        .patch(format!(
            "{base2}/api/host/admin/accounts/{}",
            default_space.owner_account_id
        ))
        .header(reqwest::header::HOST, console_domain)
        .header(reqwest::header::ORIGIN, &console_origin)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({ "space_quota": 5 }))
        .send()
        .await
        .expect("raise quota");
    assert_eq!(raise_quota.status(), StatusCode::OK);

    let hotel = client
        .post(format!("{base2}/api/host/spaces"))
        .header(reqwest::header::HOST, console_domain)
        .header(reqwest::header::ORIGIN, &console_origin)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({
            "name": "Hotel",
            "address": "hotel",
            "custom_host": "neha-hotel.qa.17usoft.com",
        }))
        .send()
        .await
        .expect("create hotel");
    assert_eq!(hotel.status(), StatusCode::OK);
    let hotel_id = hotel.json::<Value>().await.expect("hotel json")["space"]["id"]
        .as_str()
        .expect("hotel id")
        .to_owned();
    let (hotel_cookie, _) = enter_and_authenticate(
        &client,
        &base2,
        console_domain,
        &root_cookie,
        &hotel_id,
        "neha-hotel.qa.17usoft.com",
    )
    .await;
    let hotel_me = client
        .get(format!("{base2}/api/me"))
        .header(reqwest::header::HOST, "neha-hotel.qa.17usoft.com")
        .header(reqwest::header::COOKIE, &hotel_cookie)
        .send()
        .await
        .expect("hotel me");
    assert_eq!(hotel_me.status(), StatusCode::OK);

    running2.shutdown().await;
}
