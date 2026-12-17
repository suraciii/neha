//! Server startup, public UI origins, configuration, and local tickets.

use std::net::{IpAddr, SocketAddr};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Method, Request, StatusCode, Uri};
use tower::ServiceExt as _;

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn cluster_rejects_a_proxy_hostname_before_binding() {
    const CHILD: &str = "NEHA_TEST_CLUSTER_PROXY_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let error = neha_space::prepare_start(0, None)
            .await
            .err()
            .expect("Cluster proxy hostnames are refused");
        assert!(
            error.to_string().contains("IP addresses or CIDR"),
            "{error}"
        );
        return;
    }

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "server::startup::cluster_rejects_a_proxy_hostname_before_binding",
        ])
        .env(CHILD, "1")
        .env("NEHA_DEPLOYMENT_MODE", "cluster")
        .env("NEHA_TRUSTED_PROXIES", "proxy.internal")
        .env_remove("NEHA_GATEWAY_SECRET")
        .env_remove("NEHA_WORKER_SUPERVISOR_URL")
        .output()
        .expect("the child test process starts");
    assert!(
        output.status.success(),
        "the child Space failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_gateway_policy_is_enforced_at_public_entry() {
    const CHILD: &str = "NEHA_TEST_CLUSTER_POLICY_CHILD";
    const CASE: &str = "NEHA_TEST_CLUSTER_POLICY_CASE";
    if let Ok(case) = std::env::var(CASE) {
        let directory = tempfile::tempdir().unwrap();
        match case.as_str() {
            "missing-secret" | "empty-secret" => {
                let error = SpaceServer::open(test_home(directory.path()))
                    .await
                    .err()
                    .expect("Cluster refuses a missing Gateway secret");
                assert!(error.to_string().contains("NEHA_GATEWAY_SECRET"), "{error}");
            }
            "hostname" => {
                let error = SpaceServer::open(test_home(directory.path()))
                    .await
                    .err()
                    .expect("the public constructor validates Cluster proxies");
                assert!(
                    error.to_string().contains("IP addresses or CIDR"),
                    "{error}"
                );
            }
            "policy" => {
                let server = Arc::new(
                    SpaceServer::open(test_home(directory.path()))
                        .await
                        .unwrap(),
                );
                let method = Method::GET;
                let uri = Uri::from_static("/api/login");
                let mut unsigned = axum::http::HeaderMap::new();
                unsigned.insert(
                    axum::http::header::HOST,
                    HeaderValue::from_static("localhost"),
                );
                unsigned.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
                for peer in ["10.1.2.3", "127.0.0.1"] {
                    let peer = peer.parse().unwrap();
                    assert_eq!(
                        neha_space::test_support::server::client_ip_for_test(
                            &server, peer, &method, &uri, &unsigned,
                        ),
                        peer
                    );
                }

                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                let mut forged = unsigned.clone();
                forged.insert(
                    "x-neha-gateway-signature",
                    HeaderValue::from_str(&format!("t={timestamp},v={}", "00".repeat(32))).unwrap(),
                );
                assert_eq!(
                    neha_space::test_support::server::client_ip_for_test(
                        &server,
                        "10.1.2.3".parse().unwrap(),
                        &method,
                        &uri,
                        &forged,
                    ),
                    "10.1.2.3".parse::<IpAddr>().unwrap()
                );

                for peer in ["10.1.2.3", "127.0.0.1"] {
                    let mut request = Request::builder()
                        .uri("/internal/control")
                        .header("host", "localhost")
                        .body(Body::empty())
                        .unwrap();
                    request
                        .extensions_mut()
                        .insert(ConnectInfo(SocketAddr::new(peer.parse().unwrap(), 12345)));
                    let response = server.router().oneshot(request).await.unwrap();
                    assert_eq!(response.status(), StatusCode::FORBIDDEN);
                }
            }
            other => panic!("unknown Cluster policy case: {other}"),
        }
        return;
    }

    for (case, secret, proxies) in [
        ("missing-secret", None, "10.0.0.0/8"),
        ("empty-secret", Some(""), "10.0.0.0/8"),
        ("hostname", Some("gateway-secret"), "proxy.internal"),
        ("policy", Some("gateway-secret"), "10.0.0.0/8"),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "server::startup::cluster_gateway_policy_is_enforced_at_public_entry",
            ])
            .env(CHILD, "1")
            .env(CASE, case)
            .env("NEHA_DEPLOYMENT_MODE", "cluster")
            .env("NEHA_TRUSTED_PROXIES", proxies)
            .env_remove("NEHA_WORKER_SUPERVISOR_URL")
            .env("NEHA_WORKERS_DISABLED", "true")
            .env("NEHA_TEST_ALLOW_SQLITE_CLUSTER", "1");
        if let Some(secret) = secret {
            command.env("NEHA_GATEWAY_SECRET", secret);
        } else {
            command.env_remove("NEHA_GATEWAY_SECRET");
        }
        let output = command.output().expect("the child test process starts");
        assert!(
            output.status.success(),
            "Cluster policy case {case} failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn catalog_cache_follows_deployment_mode_at_public_entry() {
    const CASE: &str = "NEHA_TEST_CATALOG_MODE_CHILD";
    if let Ok(mode) = std::env::var(CASE) {
        let directory = tempfile::tempdir().unwrap();
        let server = SpaceServer::open(test_home(directory.path()))
            .await
            .unwrap();
        let cache_path =
            neha_space::test_support::server::catalog_cache_path_for_test(&server).await;
        let worker = matches!(mode.as_str(), "standalone-worker" | "cluster");
        assert_eq!(
            neha_space::test_support::server::worker_runtime_for_test(&server),
            worker,
            "the public entry selected the requested Worker runtime"
        );
        if mode == "local" {
            assert!(cache_path.ends_with("catalog/catalog.json"));
        } else {
            assert!(
                cache_path.is_empty(),
                "Standalone and Cluster keep the catalog in memory"
            );
        }
        return;
    }

    for (case, mode, worker) in [
        ("local", "local", false),
        ("standalone", "standalone", false),
        ("standalone-worker", "standalone", true),
        ("cluster", "cluster", true),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "server::startup::catalog_cache_follows_deployment_mode_at_public_entry",
            ])
            .env(CASE, case)
            .env("NEHA_DEPLOYMENT_MODE", mode);
        if worker {
            command
                .env("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787")
                .env("NEHA_WORKER_SUPERVISOR_TOKEN", "test-supervisor-token");
        } else {
            command.env_remove("NEHA_WORKER_SUPERVISOR_URL");
        }
        if mode != "local" {
            command.env("NEHA_TEST_ALLOW_SQLITE_CLUSTER", "1");
        } else {
            command.env_remove("NEHA_TEST_ALLOW_SQLITE_CLUSTER");
        }
        if mode == "cluster" {
            command.env("NEHA_GATEWAY_SECRET", "gateway-secret");
        } else {
            command.env_remove("NEHA_GATEWAY_SECRET");
        }
        let output = command.output().expect("the child test process starts");
        assert!(
            output.status.success(),
            "catalog case {case} failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// The real startup entry separates Worker backing from containerization.
///
/// A Local Space keeps its host-native `stdio` sandbox when a Supervisor
/// supplies its Hosted Computers; a containerized Space refuses `stdio` even
/// with its Workers disabled; a disabled Worker subsystem leaves no in-process
/// sandbox a Hosted Computer could use.
#[tokio::test(flavor = "multi_thread")]
async fn deployment_policy_separates_worker_backing_from_containerization() {
    const CHILD: &str = "NEHA_TEST_POLICY_CHILD";
    const CASE: &str = "NEHA_TEST_POLICY_CASE";
    if let Ok(case) = std::env::var(CASE) {
        let directory = tempfile::tempdir().unwrap();
        // Resolve the home without preparing it: the startup entry, not this
        // test, decides which local roots a deployment creates.
        let home = neha_space::Home::resolve(directory.path()).unwrap();
        let server = SpaceServer::open(home).await.unwrap();
        let stdio = neha_space::test_support::server::stdio_allowed_for_test(&server);
        let worker = neha_space::test_support::server::worker_runtime_for_test(&server);
        let (hosted, plugins) = neha_space::test_support::server::local_roots_for_test(&server);
        let workspaces = directory.path().join("workspaces");
        let plugin_data = directory.path().join("plugin-data");
        match case.as_str() {
            "local" => {
                assert!(!worker);
                assert!(stdio);
                assert!(hosted, "the process-local Hosted Computer root exists");
                assert!(plugins);
                assert!(workspaces.is_dir());
                assert!(plugin_data.is_dir());
            }
            "local-supervisor" => {
                assert!(worker);
                assert!(stdio, "a Local Space keeps its host-native stdio sandbox");
                assert!(!hosted, "the Supervisor owns the Workspace");
                assert!(plugins);
                assert!(!workspaces.exists());
                assert!(plugin_data.is_dir());
            }
            "standalone-supervisor" => {
                assert!(worker);
                assert!(!stdio, "a Worker-backed Hosted Space refuses stdio servers");
                assert!(!hosted);
                assert!(!plugins);
                assert!(!workspaces.exists());
                assert!(!plugin_data.exists());
            }
            "standalone-disabled" => {
                assert!(!worker);
                assert!(stdio);
                assert!(
                    !hosted,
                    "a disabled Worker subsystem leaves no in-process sandbox"
                );
                assert!(plugins);
                assert!(!workspaces.exists());
                assert!(plugin_data.is_dir());
            }
            "containerized-disabled" => {
                assert!(!worker);
                assert!(
                    !stdio,
                    "the container boundary refuses stdio even without Workers"
                );
                assert!(!hosted);
                assert!(!plugins);
                assert!(!workspaces.exists());
                assert!(!plugin_data.exists());
            }
            other => panic!("unknown policy case: {other}"),
        }
        return;
    }

    for (case, mode, supervisor, disabled, containerized) in [
        ("local", "local", false, false, false),
        ("local-supervisor", "local", true, false, false),
        ("standalone-supervisor", "standalone", true, false, false),
        ("standalone-disabled", "standalone", false, true, false),
        ("containerized-disabled", "standalone", false, true, true),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "server::startup::deployment_policy_separates_worker_backing_from_containerization",
            ])
            .env(CHILD, "1")
            .env(CASE, case)
            .env("NEHA_DEPLOYMENT_MODE", mode);
        if supervisor {
            command
                .env("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787")
                .env("NEHA_WORKER_SUPERVISOR_TOKEN", "test-supervisor-token");
        } else {
            command
                .env_remove("NEHA_WORKER_SUPERVISOR_URL")
                .env_remove("NEHA_WORKER_SUPERVISOR_TOKEN");
        }
        if disabled {
            command.env("NEHA_WORKERS_DISABLED", "true");
        } else {
            command.env_remove("NEHA_WORKERS_DISABLED");
        }
        if mode != "local" {
            command.env("NEHA_TEST_ALLOW_SQLITE_CLUSTER", "1");
        } else {
            command.env_remove("NEHA_TEST_ALLOW_SQLITE_CLUSTER");
        }
        if containerized {
            command.env("NEHA_CONTAINERIZED", "1");
        } else {
            command.env_remove("NEHA_CONTAINERIZED");
        }
        let output = command.output().expect("the child test process starts");
        assert!(
            output.status.success(),
            "policy case {case} failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// A Local deployment validates Worker settings too, so a conflicting pair
/// fails before a listener or database opens.
#[test]
fn a_local_deployment_validates_worker_settings_at_public_entry() {
    const CHILD: &str = "NEHA_TEST_LOCAL_WORKERS_CHILD";
    const CASE: &str = "NEHA_TEST_LOCAL_WORKERS_CASE";
    if let Ok(case) = std::env::var(CASE) {
        let error = neha_space::validate_startup_config_with_resources(
            neha_space::DeploymentMode::Local,
            None,
            true,
        )
        .expect_err("the Worker settings are invalid")
        .to_string();
        match case.as_str() {
            "conflict" => assert!(error.contains("mutually exclusive"), "{error}"),
            "value" => assert!(error.contains("NEHA_WORKERS_DISABLED"), "{error}"),
            other => panic!("unknown Worker settings case: {other}"),
        }
        return;
    }

    for (case, disabled) in [("conflict", "true"), ("value", "maybe")] {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "server::startup::a_local_deployment_validates_worker_settings_at_public_entry",
            ])
            .env(CHILD, "1")
            .env(CASE, case)
            .env("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787")
            .env("NEHA_WORKERS_DISABLED", disabled);
        let output = command.output().expect("the child test process starts");
        assert!(
            output.status.success(),
            "Worker settings case {case} failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_tls_proxy_uses_its_https_origin_and_secure_cookie() {
    let dir = tempfile::tempdir().unwrap();
    let ui = tempfile::tempdir().unwrap();
    std::fs::write(ui.path().join("index.html"), "<!doctype html>").unwrap();
    std::fs::create_dir(ui.path().join("assets")).unwrap();
    std::fs::write(ui.path().join("assets/app-abc.js"), "console.log(1)").unwrap();
    std::fs::write(
        ui.path().join("sw.js"),
        "self.addEventListener('fetch', () => {})",
    )
    .unwrap();
    std::fs::write(ui.path().join("manifest.webmanifest"), "{}").unwrap();
    std::fs::create_dir(ui.path().join("icons")).unwrap();
    std::fs::write(ui.path().join("icons/icon-192.png"), b"png").unwrap();
    let running = start_with_ui_public(
        test_home(dir.path()),
        0,
        Some(ui.path().to_path_buf()),
        Some("https://space.example.com".to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(running.browser_url(), "https://space.example.com");
    assert_eq!(
        running.public_url().as_deref(),
        Some("https://space.example.com")
    );
    let signed_in = neha_space::test_support::server::sign_in(&running, "Ada").await;
    let joined_cookie = neha_space::test_support::server::session_set_cookie(
        &running,
        signed_in["token"].as_str().unwrap(),
    );

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    assert!(joined_cookie.contains("; Secure"), "{joined_cookie}");
    assert!(
        joined_cookie.contains("; Max-Age=34560000"),
        "{joined_cookie}"
    );

    // A loopback request must move to the public TLS origin, not to the
    // Space's private browser hostname.
    let loopback = client
        .get(running.url())
        .header("host", "127.0.0.1")
        .send()
        .await
        .unwrap();
    assert_eq!(loopback.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        loopback.headers().get("location").unwrap(),
        "https://space.example.com/"
    );

    // The public page is served directly, never redirected, and carries the
    // headers a browser needs from a TLS origin.
    let page = client
        .get(format!("{}/", running.url()))
        .header("host", "space.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    assert_eq!(
        page.headers().get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(page.headers().get("cache-control").unwrap(), "no-cache");
    assert_eq!(
        page.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(page.headers().get("x-frame-options").unwrap(), "DENY");
    assert_eq!(
        page.headers().get("referrer-policy").unwrap(),
        "no-referrer"
    );
    assert_eq!(
        page.headers().get("strict-transport-security").unwrap(),
        "max-age=31536000"
    );
    let csp = page
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        csp.contains("connect-src 'self' https://space.example.com wss://space.example.com"),
        "{csp}"
    );
    assert!(csp.contains("worker-src 'self'"), "{csp}");

    // A phone installs from the same origin; the worker and manifest must
    // revalidate, while a content-named asset never does.
    let manifest = client
        .get(format!("{}/manifest.webmanifest", running.url()))
        .header("host", "space.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(
        manifest.headers().get("content-type").unwrap(),
        "application/manifest+json"
    );
    assert_eq!(manifest.headers().get("cache-control").unwrap(), "no-cache");

    let worker = client
        .get(format!("{}/sw.js", running.url()))
        .header("host", "space.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(worker.headers().get("cache-control").unwrap(), "no-cache");

    let asset = client
        .get(format!("{}/assets/app-abc.js", running.url()))
        .header("host", "space.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(
        asset.headers().get("content-type").unwrap(),
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        asset.headers().get("cache-control").unwrap(),
        "public, max-age=31536000, immutable"
    );

    let health = client
        .get(format!("{}/healthz", running.url()))
        .header("host", "space.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(health.headers().get("cache-control").unwrap(), "no-store");

    let evil = client
        .get(running.url())
        .header("host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(evil.status(), reqwest::StatusCode::FORBIDDEN);

    // A browser request through the proxy carries the public Host and the
    // matching https Origin; the Control Plane Session cookie is Secure.
    let cookie = joined_cookie.as_str();
    assert!(cookie.contains("; Secure"), "{cookie}");
    assert!(cookie.contains("; Max-Age=34560000"), "{cookie}");

    // The cookie authenticates on the public authority.
    let session = cookie.split(';').next().unwrap();
    let me = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "space.example.com")
        .header("cookie", session)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), reqwest::StatusCode::OK);

    // A page on another scheme is not this Space.
    let wrong_scheme = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "space.example.com")
        .header("origin", "http://space.example.com")
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_scheme.status(), reqwest::StatusCode::FORBIDDEN);

    // The default port and its omission name one authority.
    let default_port = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "space.example.com:443")
        .header("origin", "https://space.example.com")
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(default_port.status(), reqwest::StatusCode::OK);

    // Another port is another browser origin.
    let wrong_port = client
        .get(format!("{}/api/me", running.url()))
        .header("host", "space.example.com:8443")
        .header("origin", "https://space.example.com:8443")
        .header("cookie", cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_port.status(), reqwest::StatusCode::FORBIDDEN);

    // The page itself follows the same authority.
    let default_page = client
        .get(format!("{}/", running.url()))
        .header("host", "space.example.com:443")
        .send()
        .await
        .unwrap();
    assert_eq!(default_page.status(), reqwest::StatusCode::OK);

    running.shutdown().await;
}

#[tokio::test]
async fn a_space_refuses_an_invalid_configuration() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[storage]\nbackend = \"s3\"\nregion = \"us-east-1\"\n",
    )
    .unwrap();

    let Err(error) = crate::start(test_home(dir.path()), 0).await else {
        panic!("an invalid configuration must refuse the start");
    };

    assert!(matches!(error, ServerError::Config(_)), "{error}");
    assert!(error.to_string().contains("storage.bucket"), "{error}");
}

/// Builds one router request with the loopback peer a same-machine caller has.
async fn internal_request(
    server: &std::sync::Arc<SpaceServer>,
    path: &str,
) -> axum::response::Response {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("host", "localhost")
        .body(Body::empty())
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo("127.0.0.1:1234".parse::<SocketAddr>().unwrap()));
    server.router().oneshot(request).await.unwrap()
}

/// The id this router's Space actually serves, so a request names a real
/// Space rather than a random one that would 404 anyway.
fn served_space(server: &std::sync::Arc<SpaceServer>) -> Id {
    neha_space::test_support::server::store(server)
        .space_scope()
        .parse()
        .expect("the Space's record scope is its id")
}

/// A Local Space has no Gateway and applies control in-process; its router
/// must answer `404` for the whole internal tree instead of letting a
/// loopback peer reach it.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_space_router_answers_internal_with_404() {
    let directory = tempfile::tempdir().unwrap();
    let server = std::sync::Arc::new(
        SpaceServer::open(test_home(directory.path()))
            .await
            .unwrap(),
    );
    let space = served_space(&server);
    // The wake route is mounted on every Space router. With the Space's real
    // id the handler would answer `204` without the middleware, so this
    // assertion fails if the guard is removed; the other paths have no route
    // on this router and document the absent surface.
    let wake = format!("/internal/spaces/{space}/wake");
    assert_eq!(
        internal_request(&server, &wake).await.status(),
        StatusCode::NOT_FOUND,
        "a Local Space must not serve {wake}"
    );
    for path in [
        "/internal".to_owned(),
        format!("/internal/spaces/{space}/session-revoke"),
        format!("/internal/spaces/{space}/stop-workers"),
    ] {
        let response = internal_request(&server, &path).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "a Local Space must not serve {path}"
        );
    }
}

/// A Standalone Space runs its owner's control in-process too; the same
/// middleware branch must answer `404`. The deployment mode is process-wide,
/// so this case runs in a child process like the other mode tests.
#[tokio::test(flavor = "multi_thread")]
async fn a_standalone_space_router_answers_internal_with_404() {
    const CHILD: &str = "NEHA_TEST_INTERNAL_STANDALONE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let directory = tempfile::tempdir().unwrap();
        let server = std::sync::Arc::new(
            SpaceServer::open(test_home(directory.path()))
                .await
                .unwrap(),
        );
        let path = format!("/internal/spaces/{}/wake", served_space(&server));
        assert_eq!(
            internal_request(&server, &path).await.status(),
            StatusCode::NOT_FOUND
        );
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "server::startup::a_standalone_space_router_answers_internal_with_404",
        ])
        .env(CHILD, "1")
        .env("NEHA_DEPLOYMENT_MODE", "standalone")
        .env("NEHA_TEST_ALLOW_SQLITE_CLUSTER", "1")
        .env_remove("NEHA_GATEWAY_SECRET")
        .env_remove("NEHA_WORKER_SUPERVISOR_URL")
        .output()
        .expect("the child test process starts");
    assert!(
        output.status.success(),
        "the Standalone internal-route case failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_hands_the_admin_a_fresh_local_ticket() {
    let (dir, running, invite) = running().await;
    assert!(
        running.local_ticket.is_none(),
        "a Space with no Admin has no ticket to hand out"
    );
    join(&running, &invite, "Ada", "correct horse battery").await;
    running.shutdown().await;

    let started = crate::start(test_home(dir.path()), 0).await.unwrap();
    let path = started
        .local_ticket
        .clone()
        .expect("the Admin gets a ticket");
    assert_eq!(path, local_ticket_file(dir.path()));
    let body: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let ticket = body["ticket"].as_str().unwrap().to_owned();
    assert_eq!(body["url"], started.url());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "only the Space's User can read the ticket");
    }
    started.shutdown().await;

    // A ticket binds one start of the Space: the next start replaces it.
    let next = crate::start(test_home(dir.path()), 0).await.unwrap();
    let next_body: Value =
        serde_json::from_str(&std::fs::read_to_string(local_ticket_file(dir.path())).unwrap())
            .unwrap();
    assert_ne!(
        next_body["ticket"],
        json!(ticket),
        "a restart replaces the ticket"
    );
    let refused = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", next.url()))
        .json(&json!({"ticket": ticket}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::UNAUTHORIZED);
    let refused: Value = refused.json().await.unwrap();
    assert_eq!(refused["message"], "the ticket is not valid");
    next.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_legacy_import_refuses_local_ticket_pairing() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let issued: Value = reqwest::Client::new()
        .post(format!("{}/api/computer/ticket", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let before = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events
        .len();
    running.test_fields().secrets.mark_legacy_import_pending();

    let refused = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({"ticket": issued["ticket"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    let after = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events
        .len();
    assert_eq!(
        before, after,
        "a refused pairing appends no ComputerCreated and stores no credential"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ticket_from_the_endpoint_needs_a_session_and_pairs_once() {
    let (_dir, running, invite) = running().await;
    let unauthenticated = reqwest::Client::new()
        .post(format!("{}/api/computer/ticket", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), reqwest::StatusCode::UNAUTHORIZED);
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();

    let issued = reqwest::Client::new()
        .post(format!("{}/api/computer/ticket", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(issued.status(), reqwest::StatusCode::OK);
    let issued: Value = issued.json().await.unwrap();
    let ticket = issued["ticket"].as_str().unwrap().to_owned();

    let paired = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({"ticket": ticket, "name": "Ada's Laptop"}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    let paired: Value = paired.json().await.unwrap();
    let computer: Id = serde_json::from_value(paired["computer"].clone()).unwrap();
    let credential = paired["credential"].as_str().unwrap().to_owned();

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    let created: Vec<_> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::ComputerCreated && event.data["kind"] == json!("local")
        })
        .collect();
    assert_eq!(created.len(), 1, "one pairing records one local Computer");
    let created = &created[0].data;
    assert_eq!(created["computer"], json!(computer));
    assert_eq!(created["owner"], json!(owner));
    assert_eq!(created["kind"], json!("local"));
    assert_eq!(created["workspace"], json!(""));
    assert_eq!(
        created["name"],
        json!("Ada's Laptop"),
        "the machine's own name names the Computer it pairs"
    );

    // The credential opens the Computer channel.
    let mut admin = open_socket(&running, &token).await;
    let mut device = connect_computer(&running, &credential, computer).await;
    wait_online(&mut admin, computer).await;
    let views = command(&mut admin, Id::new(), CommandCall::ComputerList).await;
    let paired_view = views
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .expect("the paired Computer is listed");
    assert_eq!(paired_view["kind"], "local");
    assert_eq!(paired_view["name"], json!("Ada's Laptop"));

    let again = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({"ticket": issued["ticket"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), reqwest::StatusCode::UNAUTHORIZED);

    device.close(None).await.unwrap();
    admin.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_serve_ticket_file_pairs_once_and_is_deleted() {
    let (dir, running, invite) = running().await;
    join(&running, &invite, "Ada", "correct horse battery").await;
    running.shutdown().await;
    let started = crate::start(test_home(dir.path()), 0).await.unwrap();
    let path = started
        .local_ticket
        .clone()
        .expect("the Admin got a ticket");
    let body: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let ticket = body["ticket"].as_str().unwrap().to_owned();

    let paired = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", started.url()))
        .json(&json!({"ticket": ticket}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert!(
        !local_ticket_file(dir.path()).exists(),
        "the file disappears with its ticket"
    );
    started.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_start_ticket_file_disappears_with_its_ticket() {
    let (dir, running, invite) = running().await;
    join(&running, &invite, "Ada", "correct horse battery").await;
    running.shutdown().await;
    let started = crate::start(test_home(dir.path()), 0).await.unwrap();
    let path = started
        .local_ticket
        .clone()
        .expect("the Admin got a ticket");
    let body: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let start_ticket = body["ticket"].as_str().unwrap().to_owned();
    let session = sign_in(&started, "Ada").await;
    let issued = reqwest::Client::new()
        .post(format!("{}/api/computer/ticket", started.url()))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap();
    assert_eq!(issued.status(), reqwest::StatusCode::OK);

    // A ticket the endpoint issues is not the start ticket: pairing it
    // must leave the Admin's start file alone.
    let issued: Value = issued.json().await.unwrap();
    let paired = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", started.url()))
        .json(&json!({"ticket": issued["ticket"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert!(
        local_ticket_file(dir.path()).exists(),
        "another User's ticket does not delete the start ticket"
    );

    let paired = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", started.url()))
        .json(&json!({"ticket": start_ticket}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert!(
        !local_ticket_file(dir.path()).exists(),
        "the start ticket deletes its own file"
    );
    started.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_forgets_tokens_whose_computer_the_record_lost() {
    let (dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut admin = open_socket(&running, &token).await;
    let issued = reqwest::Client::new()
        .post(format!("{}/api/computer/ticket", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let issued: Value = issued.json().await.unwrap();
    let paired = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({"ticket": issued["ticket"]}))
        .send()
        .await
        .unwrap();
    let paired: Value = paired.json().await.unwrap();
    let computer: Id = serde_json::from_value(paired["computer"].clone()).unwrap();
    let credential = paired["credential"].as_str().unwrap().to_owned();
    let listed = command(&mut admin, Id::new(), CommandCall::ComputerList).await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == json!(computer) && view["paired"] == json!(true)),
        "the ticket pairing published a finalized credential"
    );

    // A token written for a Computer the record never got: the crash
    // window after a token write and before its append.
    let orphan = Id::new();
    running
        .test_fields()
        .identity
        .record_computer_token(orphan, "orphan-credential")
        .await
        .unwrap();
    admin.close(None).await.unwrap();
    running.shutdown().await;

    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    assert_eq!(
        restarted
            .test_fields()
            .identity
            .authenticate_computer("orphan-credential")
            .await
            .unwrap(),
        None,
        "a start forgets an orphan token"
    );
    assert_eq!(
        restarted
            .test_fields()
            .identity
            .authenticate_computer(&credential)
            .await
            .unwrap(),
        Some(computer),
        "a token for a recorded Computer survives the reconciliation"
    );
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == json!(computer) && view["paired"] == json!(true)),
        "a restart keeps the recorded Computer's pairing credential"
    );
    let mut device = connect_computer(&restarted, &credential, computer).await;
    wait_online(&mut socket, computer).await;
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_clears_only_its_own_spaces_ticket_file() {
    let config = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();

    // The first Space joins an Admin, then restarts so its start issues a
    // ticket file in the shared configuration directory.
    let space = crate::start(test_home_in(first.path(), config.path()), 0)
        .await
        .unwrap();
    let invite = String::new();
    join(&space, &invite, "Ada", "correct horse battery").await;
    space.shutdown().await;
    let first_space = crate::start(test_home_in(first.path(), config.path()), 0)
        .await
        .unwrap();
    let first_file = first_space
        .local_ticket
        .clone()
        .expect("the first Space issued a ticket");
    assert!(first_file.starts_with(config.path()));
    let first_body: Value =
        serde_json::from_str(&std::fs::read_to_string(&first_file).unwrap()).unwrap();
    let first_ticket = first_body["ticket"].as_str().unwrap().to_owned();

    // The second Space uses the same configuration directory: its start
    // must not clear the first Space's waiting ticket.
    let second_space = crate::start(test_home_in(second.path(), config.path()), 0)
        .await
        .unwrap();
    assert!(
        first_file.exists(),
        "another Space's start leaves the first ticket file alone"
    );
    let second_invite = String::new();
    join(
        &second_space,
        &second_invite,
        "Ada",
        "correct horse battery",
    )
    .await;
    second_space.shutdown().await;
    let second_space = crate::start(test_home_in(second.path(), config.path()), 0)
        .await
        .unwrap();
    let second_file = second_space
        .local_ticket
        .clone()
        .expect("the second Space issued a ticket");
    assert_ne!(first_file, second_file, "each Space has its own folder");
    assert!(first_file.exists(), "the first Space's ticket still waits");
    assert!(second_file.exists());
    let second_body: Value =
        serde_json::from_str(&std::fs::read_to_string(&second_file).unwrap()).unwrap();
    let second_ticket = second_body["ticket"].as_str().unwrap().to_owned();

    // The first Space's ticket pairs once, against its own Space.
    let paired = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", first_space.url()))
        .json(&json!({"ticket": first_ticket}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert!(!first_file.exists(), "its own ticket file is removed");
    assert!(second_file.exists(), "the other Space's file is untouched");
    let again = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", first_space.url()))
        .json(&json!({"ticket": first_ticket}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), reqwest::StatusCode::UNAUTHORIZED);

    // The second Space's ticket pairs its own Space.
    let paired = reqwest::Client::new()
        .post(format!("{}/api/computer/pair", second_space.url()))
        .json(&json!({"ticket": second_ticket}))
        .send()
        .await
        .unwrap();
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert!(!second_file.exists());

    first_space.shutdown().await;
    second_space.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_serve_without_a_configuration_directory_writes_no_ticket_file() {
    if std::env::var_os("NEHA_TEST_NO_CONFIG_CHILD").is_some() {
        let dir = tempfile::tempdir().unwrap();
        let running = crate::start(Home::open(dir.path()).unwrap(), 0)
            .await
            .unwrap();
        assert!(
            running.local_ticket.is_none(),
            "without a configuration directory no file ticket is written"
        );
        assert!(
            !running
                .server_home()
                .join("state")
                .join(neha_space::ticket::TICKET_FILE)
                .exists(),
            "the Space's state directory is not a ticket fallback"
        );

        // The signed-in CLI's HTTP fallback still works.
        let invite = String::new();
        let session = join(&running, &invite, "Ada", "correct horse battery").await;
        let token = session["token"].as_str().unwrap();
        let issued = reqwest::Client::new()
            .post(format!("{}/api/computer/ticket", running.url()))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(issued.status(), reqwest::StatusCode::OK);
        let issued: Value = issued.json().await.unwrap();
        let paired = reqwest::Client::new()
            .post(format!("{}/api/computer/pair", running.url()))
            .json(&json!({"ticket": issued["ticket"]}))
            .send()
            .await
            .unwrap();
        assert_eq!(paired.status(), reqwest::StatusCode::OK);
        let paired: Value = paired.json().await.unwrap();
        assert!(paired["computer"].is_string());
        running.shutdown().await;
        println!("NO_CONFIG_CHILD_OK");

        return;
    }

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("server::startup::a_serve_without_a_configuration_directory_writes_no_ticket_file")
        .arg("--nocapture")
        .env_clear()
        .env("NEHA_TEST_NO_CONFIG_CHILD", "1")
        .output()
        .expect("the child test process starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "the child Space failed: {stdout}\n{stderr}"
    );
    assert!(stdout.contains("NO_CONFIG_CHILD_OK"), "{stdout}");
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_attempts_are_rate_limited_per_address() {
    let (_dir, running, _invite) = running().await;
    let client = reqwest::Client::new();
    for attempt in 0..10 {
        let response = client
            .post(format!("{}/api/computer/pair", running.url()))
            .json(&json!({"ticket": "not-a-ticket"}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            reqwest::StatusCode::UNAUTHORIZED,
            "attempt {attempt}"
        );
    }
    let limited = client
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({"ticket": "not-a-ticket"}))
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let limited: Value = limited.json().await.unwrap();
    assert_eq!(limited["message"], "too many pairing attempts");
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ui_root_that_contains_the_configuration_directory_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    // The Space's own home is elsewhere, so this refusal is the
    // configuration directory's, not the home's. The configuration
    // directory, and so the ticket folder, does not exist yet: the check
    // must not depend on it.
    let space = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let home = test_home_in(space.path(), &config);
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><title>Neha</title>",
    )
    .unwrap();

    let result = start_with_ui(home, 0, Some(dir.path().to_path_buf())).await;

    let Err(error) = result else {
        panic!("a UI root holding the configuration directory is refused");
    };
    let ServerError::UiOverlapsConfiguration(path) = error else {
        panic!("the wrong refusal: {error:?}");
    };
    assert_eq!(path, dir.path());
    let message = ServerError::UiOverlapsConfiguration(path).to_string();
    assert!(
        message.contains("configuration and credential"),
        "the refusal names the directory: {message}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ui_root_inside_the_configuration_directory_is_refused() {
    for (case, equals) in [("inside", false), ("equal", true)] {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        let ui = if equals {
            config.clone()
        } else {
            config.join("ui")
        };
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>").unwrap();
        let home = test_home_in(&dir.path().join("space"), &config);

        let result = start_with_ui(home, 0, Some(ui.clone())).await;

        let Err(error) = result else {
            panic!("a UI root {case} the configuration directory is refused");
        };
        let ServerError::UiOverlapsConfiguration(path) = error else {
            panic!("the wrong refusal for {case}: {error:?}");
        };
        assert_eq!(path, ui);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_credential_named_in_the_environment_is_hidden_from_the_ui() {
    if std::env::var_os("NEHA_TEST_CREDENTIAL_CHILD").is_some() {
        let case = std::env::var("NEHA_TEST_CREDENTIAL_CASE").unwrap();
        let root = std::env::var_os("NEHA_TEST_HOME").expect("a test home");
        let ui = std::env::var_os("NEHA_TEST_UI_ROOT").expect("a test UI root");
        let home = Home::open(root).unwrap();
        let result = start_with_ui(home, 0, Some(std::path::PathBuf::from(ui))).await;
        if case == "absent" || case == "independent" {
            let running = result.expect("an independent UI root starts");
            assert!(
                running.local_ticket.is_none(),
                "without HOME or XDG no ticket file is written"
            );
            running.shutdown().await;
        } else {
            let Err(error) = result else {
                panic!("the credential case {case} must be refused");
            };
            assert!(
                matches!(&error, ServerError::UiOverlapsConfiguration(_)),
                "the wrong refusal for {case}: {error:?}"
            );
            assert!(
                error.to_string().contains("credential"),
                "the refusal names the credential directory: {error}"
            );
        }
        println!("CREDENTIAL_CHILD_OK");

        return;
    }

    let spawn = |case: &str,
                 ui: &std::path::Path,
                 home: &std::path::Path,
                 credential: Option<&std::path::Path>| {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .arg("--exact")
            .arg("server::startup::a_credential_named_in_the_environment_is_hidden_from_the_ui")
            .arg("--nocapture")
            .env_clear()
            .env("NEHA_TEST_CREDENTIAL_CHILD", "1")
            .env("NEHA_TEST_CREDENTIAL_CASE", case)
            .env("NEHA_TEST_UI_ROOT", ui)
            .env("NEHA_TEST_HOME", home);
        if let Some(credential) = credential {
            command.env("NEHA_CREDENTIAL", credential);
        }
        let output = command.output().expect("the child test process starts");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the child Space failed for {case}: {stdout}\n{stderr}"
        );
        assert!(stdout.contains("CREDENTIAL_CHILD_OK"), "{stdout}");
    };
    let write_ui = |root: &std::path::Path| {
        let ui = root.join("ui");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>").unwrap();
        ui
    };

    // The credential file sits directly in the UI root.
    let inside = tempfile::tempdir().unwrap();
    let ui = write_ui(inside.path());
    let home = inside.path().join("home");
    let credential = ui.join("credential.json");
    spawn("inside", &ui, &home, Some(&credential));

    // The UI root sits inside the credential's folder.
    let parent = tempfile::tempdir().unwrap();
    let ui = write_ui(parent.path());
    let home = parent.path().join("home");
    let credential = parent.path().join("credential.json");
    spawn("parent", &ui, &home, Some(&credential));

    // An independent UI root and a credential elsewhere start normally.
    let independent = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let ui = write_ui(independent.path());
    let home = independent.path().join("home");
    let credential = elsewhere.path().join("credential.json");
    spawn("independent", &ui, &home, Some(&credential));

    // Without NEHA_CREDENTIAL nothing changes.
    let absent = tempfile::tempdir().unwrap();
    let ui = write_ui(absent.path());
    let home = absent.path().join("home");
    spawn("absent", &ui, &home, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_home_named_in_the_environment_is_hidden_from_the_ui() {
    if std::env::var_os("NEHA_TEST_COMPUTER_HOME_CHILD").is_some() {
        let case = std::env::var("NEHA_TEST_COMPUTER_HOME_CASE").unwrap();
        let root = std::env::var_os("NEHA_TEST_HOME").expect("a test home");
        let ui = std::env::var_os("NEHA_TEST_UI_ROOT").expect("a test UI root");
        let home = Home::open(root).unwrap();
        let result = start_with_ui(home, 0, Some(std::path::PathBuf::from(ui))).await;
        if case == "absent" || case == "independent" {
            let running = result.expect("an independent UI root starts");
            assert!(
                running.local_ticket.is_none(),
                "without HOME or XDG no ticket file is written"
            );
            running.shutdown().await;
        } else {
            let Err(error) = result else {
                panic!("the computer-home case {case} must be refused");
            };
            assert!(
                matches!(&error, ServerError::UiOverlapsConfiguration(_)),
                "the wrong refusal for {case}: {error:?}"
            );
            assert!(
                error.to_string().contains("machine configuration"),
                "the refusal names the machine configuration directory: {error}"
            );
        }
        println!("COMPUTER_HOME_CHILD_OK");

        return;
    }

    let spawn = |case: &str,
                 ui: &std::path::Path,
                 home: &std::path::Path,
                 computer_home: Option<&std::path::Path>| {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .arg("--exact")
            .arg("server::startup::a_computer_home_named_in_the_environment_is_hidden_from_the_ui")
            .arg("--nocapture")
            .env_clear()
            .env("NEHA_TEST_COMPUTER_HOME_CHILD", "1")
            .env("NEHA_TEST_COMPUTER_HOME_CASE", case)
            .env("NEHA_TEST_UI_ROOT", ui)
            .env("NEHA_TEST_HOME", home);
        if let Some(computer_home) = computer_home {
            command.env("NEHA_COMPUTER_HOME", computer_home);
        }
        let output = command.output().expect("the child test process starts");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the child Space failed for {case}: {stdout}\n{stderr}"
        );
        assert!(stdout.contains("COMPUTER_HOME_CHILD_OK"), "{stdout}");
    };
    let write_ui = |root: &std::path::Path| {
        let ui = root.join("ui");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>").unwrap();
        ui
    };

    // The machine configuration directory sits inside the UI root.
    let inside = tempfile::tempdir().unwrap();
    let ui = write_ui(inside.path());
    let home = inside.path().join("home");
    let machine = ui.join("machine");
    spawn("inside", &ui, &home, Some(&machine));

    // The UI root sits inside the machine configuration directory.
    let enclosing = tempfile::tempdir().unwrap();
    let ui = write_ui(enclosing.path());
    let home = enclosing.path().join("home");
    let machine = enclosing.path().to_path_buf();
    spawn("enclosing", &ui, &home, Some(&machine));

    // Independent places start normally.
    let independent = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let ui = write_ui(independent.path());
    let home = independent.path().join("home");
    let machine = elsewhere.path().join("machine");
    spawn("independent", &ui, &home, Some(&machine));

    // Without NEHA_COMPUTER_HOME nothing changes.
    let absent = tempfile::tempdir().unwrap();
    let ui = write_ui(absent.path());
    let home = absent.path().join("home");
    spawn("absent", &ui, &home, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_independent_ui_root_does_not_overlap_the_configuration_directory() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(&ui).unwrap();
    std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>").unwrap();
    let home = test_home_in(&dir.path().join("space"), &config);

    let running = start_with_ui(home, 0, Some(ui)).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_without_a_configuration_directory_has_nothing_to_overlap() {
    if std::env::var_os("NEHA_TEST_NO_CONFIG_UI_CHILD").is_some() {
        let dir = tempfile::tempdir().unwrap();
        let ui = dir.path().join("ui");
        std::fs::create_dir_all(&ui).unwrap();
        std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>").unwrap();
        let home = Home::open(dir.path().join("space")).unwrap();

        let running = start_with_ui(home, 0, Some(ui)).await.unwrap();
        assert!(
            running.local_ticket.is_none(),
            "without HOME or XDG no ticket file is written"
        );
        running.shutdown().await;
        println!("NO_CONFIG_UI_CHILD_OK");

        return;
    }

    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("server::startup::a_start_without_a_configuration_directory_has_nothing_to_overlap")
        .arg("--nocapture")
        .env_clear()
        .env("NEHA_TEST_NO_CONFIG_UI_CHILD", "1")
        .output()
        .expect("the child test process starts");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "the child Space failed: {stdout}\n{stderr}"
    );
    assert!(stdout.contains("NO_CONFIG_UI_CHILD_OK"), "{stdout}");
}

struct StubRootAuthority {
    root_origin: Result<Option<String>, String>,
}

impl neha_space::server::SessionAuthority for StubRootAuthority {
    fn session_cookie_name(&self, _space_id: &str) -> String {
        "neha_space".to_owned()
    }

    fn resolve_token<'a>(
        &'a self,
        _space_id: &'a str,
        _token: &'a str,
    ) -> neha_space::server::BoxFuture<
        'a,
        Result<Option<neha_space::server::DelegatedIdentity>, String>,
    > {
        Box::pin(async { Ok(None) })
    }

    fn exchange_handoff<'a>(
        &'a self,
        _space_id: &'a str,
        _code: &'a str,
    ) -> neha_space::server::BoxFuture<
        'a,
        Result<Option<neha_space::server::DelegatedSignIn>, String>,
    > {
        Box::pin(async { Ok(None) })
    }

    fn live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn all_live_sessions<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Vec<Id>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn space_session_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
        _host_session_id: Id,
        _source: neha_space::server::DelegatedCredentialSource,
    ) -> neha_space::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }

    fn member_active<'a>(
        &'a self,
        _space_id: &'a str,
        _subject: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<bool, String>> {
        Box::pin(async { Ok(false) })
    }

    fn touch_session<'a>(
        &'a self,
        _session: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn root_origin<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<String>, String>> {
        let result = self.root_origin.clone();
        Box::pin(async move { result })
    }

    fn space_name<'a>(
        &'a self,
        _space_id: &'a str,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<String>, String>> {
        Box::pin(async { Ok(None) })
    }

    fn revoke_session<'a>(
        &'a self,
        _session: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_space_session<'a>(
        &'a self,
        _space_id: &'a str,
        _host_session_id: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn revoke_all<'a>(
        &'a self,
        _subject: &'a str,
        _caller: Id,
    ) -> neha_space::server::BoxFuture<'a, Result<Option<Vec<Id>>, String>> {
        Box::pin(async { Ok(None) })
    }
}

async fn send_bootstrap(
    router: axum::Router,
    host: &str,
    origin: Option<&str>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .method(Method::GET)
        .uri("/api/space/bootstrap")
        .header(axum::http::header::HOST, host);
    if let Some(origin) = origin {
        builder = builder.header(axum::http::header::ORIGIN, origin);
    }
    let mut request = builder.body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))));
    router.oneshot(request).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn space_bootstrap_reports_unauthenticated_topology_for_single_origin_and_subdomain() {
    // 1. Local SingleOrigin over a real TCP listener: works unauthenticated,
    // sets Cache-Control: no-store, emits zero tenant fields, and enforces Host/Origin guard.
    let (_dir, running, _) = running().await;
    let client = reqwest::Client::new();
    let expected_origin = running.browser_url();
    let browser_host = expected_origin
        .strip_prefix("http://")
        .expect("local browser origin");

    let response = client
        .get(format!("{}/api/space/bootstrap", running.url()))
        .header(reqwest::header::HOST, browser_host)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(
        body,
        json!({
            "ux_mode": "single",
            "address_mode": "single_origin",
            "deployment_mode": "local",
            "direct_invitations": false,
            "root_origin": expected_origin,
        })
    );

    let bad_host = client
        .get(format!("{}/api/space/bootstrap", running.url()))
        .header(reqwest::header::HOST, "evil.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);

    let bad_origin = client
        .get(format!("{}/api/space/bootstrap", running.url()))
        .header(reqwest::header::HOST, browser_host)
        .header(reqwest::header::ORIGIN, "https://evil.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);
    running.shutdown().await;

    // 2. Dual-Origin Local SingleOrigin: external HTTPS request returns the external
    // root_origin (never loopback) with HSTS and no-store; loopback request keeps local origin.
    let dual_dir = tempfile::tempdir().unwrap();
    let dual_policy = neha_space::DeploymentPolicy::resolve(
        neha_space::DeploymentMode::Local,
        false,
        None,
        false,
        false,
        Some(1),
    )
    .unwrap();
    let dual_space = neha_space::OpeningSpace::open(neha_space::server::SpaceOptions {
        home: test_home(dual_dir.path()),
        ui: None,
        tool_timeout: neha_space::server::DEFAULT_TOOL_TIMEOUT,
        public_url: Some("http://neha-dual.localhost:7337".to_owned()),
        external_origin: Some("https://remote.neha.test".to_owned()),
        workers: neha_space::WorkerPlan::LocalOnly,
        proxy: neha_space::proxy::ProxyConfig::local_for_test(),
        kek: None,
        containerized: false,
        database_plan: None,
        clock: Arc::new(neha_space::clock::SystemClock),
        presence_clock: Box::new(neha_space::presence::SystemClock),
        private_roots: neha_space::PrivateRoots::default(),
        delegated: Some(neha_space::server::DelegatedSpaceOptions {
            authority: Arc::new(StubRootAuthority {
                root_origin: Ok(None),
            }),
            directory: Arc::new(neha_space::test_support::server::TestSpaceDirectory),
            space_id: Some(Id::new().to_string()),
            policy: dual_policy,
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: None,
            shared: None,
            models: None,
            deployment_plugins: None,
            hosted_compute: None,
        }),
    })
    .await
    .unwrap();
    let dual_router = dual_space.server().router();

    let external_resp = send_bootstrap(dual_router.clone(), "remote.neha.test", None).await;
    assert_eq!(external_resp.status(), StatusCode::OK);
    assert_eq!(
        external_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert!(
        external_resp
            .headers()
            .contains_key(axum::http::header::STRICT_TRANSPORT_SECURITY)
    );
    let external_bytes = axum::body::to_bytes(external_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let external_json: serde_json::Value = serde_json::from_slice(&external_bytes).unwrap();
    assert_eq!(
        external_json,
        json!({
            "ux_mode": "single",
            "address_mode": "single_origin",
            "deployment_mode": "local",
            "direct_invitations": false,
            "root_origin": "https://remote.neha.test",
        })
    );

    let local_resp = send_bootstrap(dual_router, "neha-dual.localhost:7337", None).await;
    assert_eq!(local_resp.status(), StatusCode::OK);
    let local_bytes = axum::body::to_bytes(local_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let local_json: serde_json::Value = serde_json::from_slice(&local_bytes).unwrap();
    assert_eq!(
        local_json,
        json!({
            "ux_mode": "single",
            "address_mode": "single_origin",
            "deployment_mode": "local",
            "direct_invitations": false,
            "root_origin": "http://neha-dual.localhost:7337",
        })
    );
    drop(dual_space);

    // 3. Subdomain Standalone: returns authoritative root_origin from SessionAuthority,
    // and answers 503 Service Unavailable when the authority cannot resolve it.
    let sub_policy = neha_space::DeploymentPolicy::resolve(
        neha_space::DeploymentMode::Standalone,
        true,
        Some("neha.example.com"),
        false,
        false,
        None,
    )
    .unwrap();
    let sub_dir = tempfile::tempdir().unwrap();
    let sub_space = neha_space::OpeningSpace::open(neha_space::server::SpaceOptions {
        home: test_home(sub_dir.path()),
        ui: None,
        tool_timeout: neha_space::server::DEFAULT_TOOL_TIMEOUT,
        public_url: Some("https://team.neha.example.com".to_owned()),
        external_origin: None,
        workers: neha_space::WorkerPlan::LocalOnly,
        proxy: neha_space::proxy::ProxyConfig::standalone_for_test(),
        kek: None,
        containerized: false,
        database_plan: Some(neha_space::DatabasePlan::Sqlite),
        clock: Arc::new(neha_space::clock::SystemClock),
        presence_clock: Box::new(neha_space::presence::SystemClock),
        private_roots: neha_space::PrivateRoots::default(),
        delegated: Some(neha_space::server::DelegatedSpaceOptions {
            authority: Arc::new(StubRootAuthority {
                root_origin: Ok(Some("https://neha.example.com".to_owned())),
            }),
            directory: Arc::new(neha_space::test_support::server::TestSpaceDirectory),
            space_id: Some(Id::new().to_string()),
            policy: sub_policy.clone(),
            cluster_node: None,
            database: None,
            space_id_override: None,
            storage: None,
            shared: None,
            models: None,
            deployment_plugins: None,
            hosted_compute: None,
        }),
    })
    .await
    .unwrap();
    let sub_resp = send_bootstrap(
        sub_space.server().router(),
        "team.neha.example.com",
        Some("https://team.neha.example.com"),
    )
    .await;
    assert_eq!(sub_resp.status(), StatusCode::OK);
    assert_eq!(
        sub_resp
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let sub_bytes = axum::body::to_bytes(sub_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let sub_json: serde_json::Value = serde_json::from_slice(&sub_bytes).unwrap();
    assert_eq!(
        sub_json,
        json!({
            "ux_mode": "multi",
            "address_mode": "subdomain",
            "deployment_mode": "standalone",
            "direct_invitations": false,
            "root_origin": "https://neha.example.com",
            "allow_private_endpoints": false,
        })
    );
    drop(sub_space);

    for missing in [Ok(None), Err("authority down".to_owned())] {
        let missing_dir = tempfile::tempdir().unwrap();
        let missing_space = neha_space::OpeningSpace::open(neha_space::server::SpaceOptions {
            home: test_home(missing_dir.path()),
            ui: None,
            tool_timeout: neha_space::server::DEFAULT_TOOL_TIMEOUT,
            public_url: Some("https://team.neha.example.com".to_owned()),
            external_origin: None,
            workers: neha_space::WorkerPlan::LocalOnly,
            proxy: neha_space::proxy::ProxyConfig::standalone_for_test(),
            kek: None,
            containerized: false,
            database_plan: Some(neha_space::DatabasePlan::Sqlite),
            clock: Arc::new(neha_space::clock::SystemClock),
            presence_clock: Box::new(neha_space::presence::SystemClock),
            private_roots: neha_space::PrivateRoots::default(),
            delegated: Some(neha_space::server::DelegatedSpaceOptions {
                authority: Arc::new(StubRootAuthority {
                    root_origin: missing,
                }),
                directory: Arc::new(neha_space::test_support::server::TestSpaceDirectory),
                space_id: Some(Id::new().to_string()),
                policy: sub_policy.clone(),
                cluster_node: None,
                database: None,
                space_id_override: None,
                storage: None,
                shared: None,
                models: None,
                deployment_plugins: None,
                hosted_compute: None,
            }),
        })
        .await
        .unwrap();
        let resp = send_bootstrap(
            missing_space.server().router(),
            "team.neha.example.com",
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            resp.headers()
                .get(axum::http::header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store")
        );
        drop(missing_space);
    }
}
