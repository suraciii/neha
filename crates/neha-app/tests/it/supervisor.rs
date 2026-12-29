//! `neha supervisor` subprocess integration tests: startup refusals (Local and
//! Standalone) and live Standalone lifecycle over a Unix-socket Docker Engine.

use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::get;
use serde_json::json;
use tokio::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_neha");

/// Builds a `neha supervisor` command with every Supervisor environment
/// variable cleared so nothing leaks in from the developer's shell.
fn supervisor_command(arguments: &[&str]) -> Command {
    let mut command = Command::new(BIN);
    command
        .arg("supervisor")
        .args(arguments)
        .env_remove("NEHA_SUPERVISOR_MODE")
        .env_remove("NEHA_SUPERVISOR_TOKEN")
        .env_remove("NEHA_SUPERVISOR_BIND")
        .env_remove("NEHA_SUPERVISOR_PORT")
        .env_remove("NEHA_BRIDGE_BIND")
        .env_remove("NEHA_BRIDGE_PORT")
        .env_remove("NEHA_WORKER_IMAGE")
        .env_remove("NEHA_WORKER_PULL_MISSING")
        .env_remove("NEHA_WORKER_VOLUME_PREFIX")
        .env_remove("NEHA_LOCAL_SUPERVISOR_NETWORK")
        .env_remove("NEHA_SPACE_URL")
        .env_remove("NEHA_PUBLIC_HOST")
        .env_remove("NEHA_WORKER_INTERNAL_NETWORK")
        .env_remove("NEHA_WORKER_PUBLIC_NETWORK")
        .env_remove("NEHA_WORKER_EGRESS")
        .env_remove("NEHA_HOST_DATA_DIR")
        .env_remove("NEHA_CONTAINER_WORKSPACES_DIR")
        .env_remove("NEHA_CONTAINER_SPACES_DIR")
        .env_remove("NEHA_WORKSPACES_VOLUME")
        .env_remove("NEHA_SPACES_VOLUME")
        .env_remove("NEHA_WORKER_CPUS")
        .env_remove("NEHA_WORKER_MEMORY")
        .env_remove("NEHA_WORKER_PIDS")
        .env_remove("NEHA_WORKER_SHM_SIZE")
        .env_remove("DOCKER_HOST")
        .env_remove("NEHA_LOG")
        .kill_on_drop(true);
    command
}

async fn run_supervisor(arguments: &[&str]) -> std::process::Output {
    let mut command = supervisor_command(arguments);
    tokio::time::timeout(Duration::from_secs(20), command.output())
        .await
        .expect("the Supervisor did not refuse in time")
        .expect("the Supervisor could not start")
}

#[tokio::test]
async fn a_missing_token_refuses_startup_with_exit_two() {
    let output = run_supervisor(&[]).await;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("NEHA_SUPERVISOR_TOKEN"), "{stderr}");
}

#[tokio::test]
async fn an_old_docker_api_refuses_startup_with_exit_two() {
    let app = Router::new().route(
        "/version",
        get(|| async { Json(json!({"ApiVersion": "1.44", "Version": "24.0.9"})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = format!("http://{address}");
    let output = run_supervisor(&["--token", "secret", "--docker-host", &endpoint]).await;
    task.abort();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("1.44"), "{stderr}");
    assert!(stderr.contains("1.45"), "{stderr}");
    assert!(stderr.contains("upgrade"), "{stderr}");
}

#[tokio::test]
async fn an_unreachable_docker_endpoint_refuses_startup_with_exit_two() {
    // Keep a bound-but-unlistening socket alive so the ephemeral port stays
    // reserved and refuses connections without a bind-and-drop TOCTOU race.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let address = socket.local_addr().unwrap();
    let endpoint = format!("http://{address}");
    let output = run_supervisor(&["--token", "secret", "--docker-host", &endpoint]).await;
    drop(socket);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not be reached"), "{stderr}");
    assert!(stderr.contains("DOCKER_HOST"), "{stderr}");
}

#[tokio::test]
async fn standalone_invalid_startup_configurations_refuse_with_exit_two() {
    // Missing NEHA_HOST_DATA_DIR in bind mode.
    let output = run_supervisor(&["--mode", "standalone", "--token", "secret"]).await;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("NEHA_HOST_DATA_DIR"), "{stderr}");

    // Duplicate volume names in volume mode.
    let output = run_supervisor(&[
        "--mode",
        "standalone",
        "--token",
        "secret",
        "--workspaces-volume",
        "shared-vol",
        "--spaces-volume",
        "shared-vol",
    ])
    .await;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("different volumes"), "{stderr}");

    // Unknown NEHA_WORKER_EGRESS value.
    let output = run_supervisor(&[
        "--mode",
        "standalone",
        "--token",
        "secret",
        "--host-data-dir",
        "/var/lib/neha/data",
        "--worker-egress",
        "sometimes",
    ])
    .await;
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("NEHA_WORKER_EGRESS"), "{stderr}");

    // Volume mode refuses Docker API 1.44.
    let app = Router::new().route(
        "/version",
        get(|| async { Json(json!({"ApiVersion": "1.44", "Version": "25.0.0"})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = format!("http://{address}");
    let output = run_supervisor(&[
        "--mode",
        "standalone",
        "--token",
        "secret",
        "--workspaces-volume",
        "neha-workspaces",
        "--spaces-volume",
        "neha-spaces",
        "--docker-host",
        &endpoint,
    ])
    .await;
    task.abort();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("1.44"), "{stderr}");
    assert!(stderr.contains("1.45"), "{stderr}");
}

#[cfg(unix)]
mod unix_subprocess {
    use std::process::Stdio;
    use std::sync::{Arc, Mutex};

    use axum::body::Bytes;
    use axum::extract::Request;
    use axum::http::StatusCode;
    use axum::routing::any;
    use serde_json::Value;
    use tokio::io::{AsyncBufReadExt as _, BufReader};

    use super::*;

    const COMPUTER: &str = "01a22192-5fb4-705f-b0c8-9cf53048763a";
    const SPACE: &str = "01a22190-0000-7000-8000-000000000000";

    #[derive(Default)]
    struct MockDockerState {
        calls: Vec<(String, String, Option<Value>)>,
        containers: Vec<Value>,
        next_id: u64,
    }

    async fn start_unix_mock_docker(
        socket_path: &std::path::Path,
        api_version: &'static str,
    ) -> (Arc<Mutex<MockDockerState>>, tokio::task::JoinHandle<()>) {
        start_unix_mock_docker_with_range(socket_path, api_version, None, api_version).await
    }

    async fn start_unix_mock_docker_with_range(
        socket_path: &std::path::Path,
        daemon_api_version: &'static str,
        min_api_version: Option<&'static str>,
        expected_client_api: &'static str,
    ) -> (Arc<Mutex<MockDockerState>>, tokio::task::JoinHandle<()>) {
        let state = Arc::new(Mutex::new(MockDockerState::default()));
        let shared = Arc::clone(&state);
        let app = Router::new().fallback(any(move |request: Request| {
            let shared = Arc::clone(&shared);
            async move {
                let method = request.method().as_str().to_owned();
                let uri = request.uri().clone();
                let path = uri.path().to_owned();
                let query = uri.query().unwrap_or_default().to_owned();
                let full_path = if query.is_empty() {
                    path.clone()
                } else {
                    format!("{path}?{query}")
                };
                let body_bytes: Bytes = axum::body::to_bytes(request.into_body(), 1024 * 1024)
                    .await
                    .unwrap_or_default();
                let body: Option<Value> = if body_bytes.is_empty() {
                    None
                } else {
                    serde_json::from_slice(&body_bytes).ok()
                };
                let mut guard = shared.lock().unwrap();
                guard.calls.push((method.clone(), full_path, body.clone()));

                if path == "/version" {
                    let mut version_body =
                        json!({"ApiVersion": daemon_api_version, "Version": "26.1.0"});
                    if let Some(min_api) = min_api_version {
                        version_body["MinAPIVersion"] = json!(min_api);
                    }
                    return (StatusCode::OK, Json(version_body));
                }
                let prefix = format!("/v{expected_client_api}");
                let Some(rel) = path.strip_prefix(&prefix) else {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"message": format!("unexpected api prefix in {path}")})),
                    );
                };
                if method == "GET" && rel == "/_ping" {
                    return (StatusCode::OK, Json(json!("OK")));
                }

                if method == "GET"
                    && let Some(name) = rel
                        .strip_prefix("/containers/")
                        .and_then(|rest| rest.strip_suffix("/json"))
                {
                    let needle = format!("/{name}");
                    if let Some(found) = guard
                        .containers
                        .iter()
                        .find(|item| item["Name"].as_str() == Some(needle.as_str()))
                    {
                        return (StatusCode::OK, Json(found.clone()));
                    }
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({"message": "no such container"})),
                    );
                }
                // `auto` verifies the Worker image's egress-guard label before
                // it creates or starts anything; the mock image carries it.
                if method == "GET"
                    && rel
                        .strip_prefix("/images/")
                        .is_some_and(|rest| rest.ends_with("/json"))
                {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "Id": "sha256:mock",
                            "Config": {"Labels": {"org.neha.egress-guard": "1"}},
                        })),
                    );
                }
                if method == "POST" && rel == "/containers/create" {
                    let name = query.strip_prefix("name=").unwrap_or("worker").to_owned();
                    let body = body.unwrap_or(Value::Null);
                    guard.next_id += 1;
                    let id = format!("mock-container-{}", guard.next_id);
                    guard.containers.push(json!({
                        "Id": id,
                        "Name": format!("/{name}"),
                        "Image": "sha256:mock",
                        "Config": {
                            "Image": body.get("Image").cloned(),
                            "User": body.get("User").cloned(),
                            "Labels": body.get("Labels").cloned().unwrap_or(json!({})),
                            "Env": body.get("Env").cloned().unwrap_or(json!([])),
                            "WorkingDir": body.get("WorkingDir").cloned(),
                        },
                        "State": {"Running": false},
                        "HostConfig": body.get("HostConfig").cloned().unwrap_or(Value::Null),
                    }));
                    return (StatusCode::CREATED, Json(json!({"Id": id})));
                }
                if method == "POST"
                    && let Some(id) = rel
                        .strip_prefix("/containers/")
                        .and_then(|rest| rest.strip_suffix("/start"))
                {
                    if let Some(item) = guard
                        .containers
                        .iter_mut()
                        .find(|item| item["Id"].as_str() == Some(id))
                    {
                        item["State"]["Running"] = json!(true);
                        return (StatusCode::NO_CONTENT, Json(Value::Null));
                    }
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({"message": "no such container"})),
                    );
                }
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"message": format!("unhandled {method} {path}")})),
                )
            }
        }));

        let listener = tokio::net::UnixListener::bind(socket_path).unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (state, task)
    }

    async fn read_listening_url(child: &mut tokio::process::Child) -> String {
        let stdout = child.stdout.take().expect("piped stdout");
        let mut lines = BufReader::new(stdout).lines();
        let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
            .await
            .expect("Supervisor did not print listening line in time")
            .expect("stdout readable")
            .expect("Supervisor exited before printing listening line");
        let url = line
            .strip_prefix("supervisor: listening on ")
            .unwrap_or_else(|| panic!("unexpected listening line: {line:?}"))
            .to_owned();
        // Standalone mode must NOT print a bridge listening line.
        let maybe_bridge =
            tokio::time::timeout(Duration::from_millis(100), lines.next_line()).await;
        if let Ok(Ok(Some(extra))) = maybe_bridge {
            assert!(
                !extra.contains("bridge listening"),
                "Standalone mode must not start a bridge: {extra:?}"
            );
        }
        url
    }

    async fn send_sigterm_and_assert_clean_exit(child: &mut tokio::process::Child) {
        let pid = child.id().expect("running child pid").to_string();
        let status = std::process::Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .expect("kill command runs");
        assert!(status.success(), "SIGTERM delivered");
        let exit = tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .expect("Supervisor did not exit after SIGTERM")
            .expect("wait succeeds");
        assert!(exit.success(), "expected clean SIGTERM exit, got {exit}");
    }

    #[tokio::test]
    async fn standalone_subprocess_over_unix_socket_bind_mode_and_sigterm_keeps_workers() {
        let tmp = tempfile::TempDir::new().unwrap();
        let sock = tmp.path().join("docker.sock");
        let workspaces = tmp.path().join("workspaces");
        let spaces = tmp.path().join("spaces");
        let host_data = tmp.path().join("host-data-uncreated");
        std::fs::create_dir(&workspaces).unwrap();
        std::fs::create_dir(&spaces).unwrap();

        let (docker_state, docker_task) = start_unix_mock_docker(&sock, "1.43").await;

        let mut command = supervisor_command(&["--mode", "standalone"]);
        command
            .env("NEHA_SUPERVISOR_TOKEN", "compose-secret")
            .env("NEHA_SUPERVISOR_BIND", "127.0.0.1")
            .env("NEHA_SUPERVISOR_PORT", "0")
            .env("NEHA_HOST_DATA_DIR", &host_data)
            .env("NEHA_CONTAINER_WORKSPACES_DIR", &workspaces)
            .env("NEHA_CONTAINER_SPACES_DIR", &spaces)
            .env("NEHA_SPACE_URL", "http://space:7337")
            .env("NEHA_PUBLIC_HOST", "neha.example.com")
            .env("NEHA_WORKER_IMAGE", "neha-worker:dev")
            .env("NEHA_WORKER_EGRESS", "auto")
            .env("DOCKER_HOST", format!("unix://{}", sock.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command.spawn().expect("spawn neha supervisor");
        let base_url = read_listening_url(&mut child).await;
        assert!(
            !host_data.exists(),
            "Supervisor must not create NEHA_HOST_DATA_DIR"
        );

        let http = reqwest::Client::new();
        // Public health check.
        let health = http
            .get(format!("{base_url}/healthz"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), reqwest::StatusCode::OK);

        // Auth-before-routing on unknown route.
        let unauth = http
            .get(format!("{base_url}/v1/unknown"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // PUT /v1/local-space is absent in Standalone mode.
        let local_space = http
            .put(format!("{base_url}/v1/local-space"))
            .bearer_auth("compose-secret")
            .json(&json!({"url": "http://host.docker.internal:8790", "host": "localhost:7337"}))
            .send()
            .await
            .unwrap();
        assert_eq!(local_space.status(), reqwest::StatusCode::NOT_FOUND);

        // POST /v1/workers works without registration.
        let create = http
            .post(format!("{base_url}/v1/workers"))
            .bearer_auth("compose-secret")
            .header("x-neha-epoch", "0")
            .json(&json!({
                "computer": COMPUTER,
                "workspace": format!("workspaces/{COMPUTER}"),
                "token": "worker-token",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(create.status(), reqwest::StatusCode::CREATED);
        let created_body: Value = create.json().await.unwrap();
        assert_eq!(created_body["container"], "mock-container-1");
        assert!(workspaces.join(COMPUTER).is_dir());

        // Start Worker and verify reset while running is refused with 409.
        let start = http
            .post(format!("{base_url}/v1/workers/{COMPUTER}/start"))
            .bearer_auth("compose-secret")
            .header("x-neha-epoch", "0")
            .send()
            .await
            .unwrap();
        assert_eq!(start.status(), reqwest::StatusCode::NO_CONTENT);

        let reset = http
            .post(format!("{base_url}/v1/workers/{COMPUTER}/reset"))
            .bearer_auth("compose-secret")
            .header("x-neha-epoch", "0")
            .send()
            .await
            .unwrap();
        assert_eq!(reset.status(), reqwest::StatusCode::CONFLICT);

        // Graceful SIGTERM exits 0 and leaves the running Worker untouched.
        send_sigterm_and_assert_clean_exit(&mut child).await;
        docker_task.abort();

        let state = docker_state.lock().unwrap();
        let create_call = state
            .calls
            .iter()
            .find(|(method, path, _)| {
                method == "POST" && path.starts_with("/v1.43/containers/create")
            })
            .expect("v1.43 container create recorded");
        let create_body = create_call.2.as_ref().unwrap();
        // The Standalone `auto` Worker starts as the guard user, installs its
        // netns egress policy, and only then drops to `10001:10001`.
        assert_eq!(create_body["User"], "0:0");
        assert_eq!(
            create_body["HostConfig"]["CapAdd"],
            json!(["NET_ADMIN", "SETUID", "SETGID", "SETPCAP", "KILL"])
        );
        assert!(
            create_body["Env"]
                .as_array()
                .unwrap()
                .contains(&json!("NEHA_WORKER_EGRESS_GUARD=1"))
        );
        assert_eq!(
            create_body["HostConfig"]["Binds"],
            json!([format!(
                "{}/workspaces/{COMPUTER}:/workspace:rw",
                host_data.display()
            )])
        );
        assert_eq!(
            create_body["HostConfig"]["Tmpfs"]["/tmp"],
            "rw,noexec,nosuid,nodev,size=256m"
        );
        assert_eq!(create_body["HostConfig"]["NetworkMode"], "neha-workers");
        assert!(create_body["Labels"].get("neha.local.supervisor").is_none());
        assert!(
            create_body["Env"]
                .as_array()
                .unwrap()
                .contains(&json!("NEHA_WORKER_HOST=neha.example.com"))
        );
        assert!(
            state
                .calls
                .iter()
                .all(|(_, path, _)| !path.ends_with("/stop") && !path.contains("/networks")),
            "Standalone shutdown must not stop Workers or touch Docker networks: {:?}",
            state.calls
        );
    }

    #[tokio::test]
    async fn standalone_subprocess_volume_subpath_mode_uses_v1_45_and_restricted_egress() {
        let tmp = tempfile::TempDir::new().unwrap();
        let sock = tmp.path().join("docker.sock");
        let workspaces = tmp.path().join("workspaces");
        let spaces = tmp.path().join("spaces");
        std::fs::create_dir(&workspaces).unwrap();
        std::fs::create_dir(&spaces).unwrap();

        let (docker_state, docker_task) = start_unix_mock_docker(&sock, "1.45").await;

        let mut command = supervisor_command(&[]);
        command
            .env("NEHA_SUPERVISOR_MODE", "standalone")
            .env("NEHA_SUPERVISOR_TOKEN", "volume-secret")
            .env("NEHA_SUPERVISOR_BIND", "127.0.0.1:0")
            .env("NEHA_HOST_DATA_DIR", "")
            .env("NEHA_WORKSPACES_VOLUME", "neha-workspaces")
            .env("NEHA_SPACES_VOLUME", "neha-spaces")
            .env("NEHA_CONTAINER_WORKSPACES_DIR", &workspaces)
            .env("NEHA_CONTAINER_SPACES_DIR", &spaces)
            .env("NEHA_SPACE_URL", "http://space:7337")
            .env("NEHA_PUBLIC_HOST", "neha.example.com")
            .env("NEHA_WORKER_EGRESS", "restricted")
            .env("DOCKER_HOST", format!("unix://{}", sock.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command.spawn().expect("spawn neha supervisor");
        let base_url = read_listening_url(&mut child).await;

        let http = reqwest::Client::new();
        let create = http
            .post(format!("{base_url}/v1/workers"))
            .bearer_auth("volume-secret")
            .header("x-neha-epoch", "0")
            .json(&json!({
                "computer": COMPUTER,
                "workspace": format!("spaces/{SPACE}/workspaces/{COMPUTER}"),
                "space_id": SPACE,
                "public_host": "team-1.neha.example.com",
                "token": "worker-token",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(create.status(), reqwest::StatusCode::CREATED);

        send_sigterm_and_assert_clean_exit(&mut child).await;
        docker_task.abort();

        let state = docker_state.lock().unwrap();
        let create_call = state
            .calls
            .iter()
            .find(|(method, path, _)| {
                method == "POST" && path.starts_with("/v1.45/containers/create")
            })
            .expect("v1.45 container create recorded");
        let create_body = create_call.2.as_ref().unwrap();
        assert!(create_body["HostConfig"].get("Binds").is_none());
        assert_eq!(
            create_body["HostConfig"]["Mounts"],
            json!([{
                "Type": "volume",
                "Source": "neha-spaces",
                "Target": "/workspace",
                "VolumeOptions": {"Subpath": format!("{SPACE}/workspaces/{COMPUTER}")},
            }])
        );
        assert_eq!(create_body["HostConfig"]["NetworkMode"], "neha-internal");
        assert!(
            create_body["Env"]
                .as_array()
                .unwrap()
                .contains(&json!("NEHA_WORKER_HOST=team-1.neha.example.com"))
        );
    }

    #[tokio::test]
    async fn standalone_bind_mode_negotiates_v1_45_on_docker_29_and_ignores_http_proxy() {
        let tmp = tempfile::TempDir::new().unwrap();
        let sock = tmp.path().join("docker.sock");
        let workspaces = tmp.path().join("workspaces");
        let spaces = tmp.path().join("spaces");
        let host_data = tmp.path().join("host-data");
        std::fs::create_dir(&workspaces).unwrap();
        std::fs::create_dir(&spaces).unwrap();

        // Docker 29.1.3 reports ApiVersion 1.52 and MinAPIVersion 1.44 (rejecting /v1.43/*).
        let (docker_state, docker_task) =
            start_unix_mock_docker_with_range(&sock, "1.52", Some("1.44"), "1.45").await;

        let mut command = supervisor_command(&["--mode", "standalone"]);
        command
            .env("NEHA_SUPERVISOR_TOKEN", "docker29-secret")
            .env("NEHA_SUPERVISOR_BIND", "127.0.0.1")
            .env("NEHA_SUPERVISOR_PORT", "0")
            .env("NEHA_HOST_DATA_DIR", &host_data)
            .env("NEHA_CONTAINER_WORKSPACES_DIR", &workspaces)
            .env("NEHA_CONTAINER_SPACES_DIR", &spaces)
            .env("NEHA_SPACE_URL", "http://space:7337")
            .env("NEHA_PUBLIC_HOST", "neha.example.com")
            .env("NEHA_WORKER_IMAGE", "neha-worker:dev")
            .env("NEHA_WORKER_EGRESS", "auto")
            .env("DOCKER_HOST", format!("unix://{}", sock.display()))
            // An unreachable HTTP_PROXY must never hijack Unix-socket Docker calls.
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("http_proxy", "http://127.0.0.1:1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command.spawn().expect("spawn neha supervisor");
        let base_url = read_listening_url(&mut child).await;

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let health = http
            .get(format!("{base_url}/healthz"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), reqwest::StatusCode::OK);

        let create = http
            .post(format!("{base_url}/v1/workers"))
            .bearer_auth("docker29-secret")
            .header("x-neha-epoch", "0")
            .json(&json!({
                "computer": COMPUTER,
                "workspace": format!("workspaces/{COMPUTER}"),
                "token": "worker-token",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(create.status(), reqwest::StatusCode::CREATED);

        send_sigterm_and_assert_clean_exit(&mut child).await;
        docker_task.abort();

        let state = docker_state.lock().unwrap();
        assert!(
            state.calls.iter().any(|(method, path, _)| method == "POST"
                && path.starts_with("/v1.45/containers/create")),
            "Docker 29 host-bind mode must negotiate v1.45: {:?}",
            state.calls
        );
        assert!(
            state
                .calls
                .iter()
                .all(|(_, path, _)| !path.starts_with("/v1.43/")),
            "Docker 29 must never receive /v1.43 requests: {:?}",
            state.calls
        );
    }
}
