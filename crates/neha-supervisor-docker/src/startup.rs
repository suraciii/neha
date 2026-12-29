//! Startup: Docker discovery, mode-specific networking, listeners, and shutdown.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::bridge::{BridgeState, LocalSpace};
use crate::config::{AdmissionSettings, Config, ConfigError, EgressMode, RuntimeMode};
use crate::docker::{ConnectedDocker, Docker, DockerError, DockerRequest, encode_component};
use crate::http::{AppState, router as supervisor_router};
use crate::platform::{self, Platform, gateway_from_network};
use crate::supervisor::{ACTIVE_RECONCILE_INTERVAL, Settings, Supervisor};
use crate::worker_bin::{self, WorkerBin};

/// A Supervisor that is listening.
pub struct Running {
    /// The control API's address.
    pub supervisor_addr: SocketAddr,
    /// The Local bridge's address (`None` in [`RuntimeMode::Standalone`]).
    pub bridge_addr: Option<SocketAddr>,
    mode: RuntimeMode,
    docker: Arc<crate::docker::HttpDocker>,
    supervisor: Arc<Supervisor>,
    created_network: Option<String>,
    shutdown: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl Running {
    /// Stops listeners cleanly and performs mode-specific cleanup.
    ///
    /// - In [`RuntimeMode::Local`]: drains both listeners, stops every Worker
    ///   owned by this Local Supervisor (keeping Workspace volumes), and
    ///   removes the bridge network this process created.
    /// - In [`RuntimeMode::Standalone`]: drains in-flight HTTP requests and
    ///   exits cleanly without stopping Worker containers or deleting Docker
    ///   networks.
    pub async fn shutdown(self) {
        self.shutdown.send_replace(true);
        for task in self.tasks {
            let _ = task.await;
        }
        // A Worker image pull runs outside every per-Computer lock, so the
        // listeners draining is not enough: cancel the pulls before stopping
        // the Workers, or one hung on Docker's stream would outlive the
        // process.
        self.supervisor.shutdown().await;
        if self.mode != RuntimeMode::Local {
            return;
        }
        match self.supervisor.stop_local_workers().await {
            Ok(workers) => tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.workers.stopped",
                workers,
                "the Local Space's Workers were stopped for shutdown"
            ),
            Err(error) => tracing::warn!(
                target: "neha::supervisor",
                event = "supervisor.workers.stop_failed",
                error_message = %error,
                "the Local Space's Workers could not be stopped"
            ),
        }
        if let Some(network) = self.created_network {
            let request =
                DockerRequest::delete(format!("/networks/{}", encode_component(&network)));
            match self.docker.call(request).await {
                Ok(_) => tracing::info!(
                    target: "neha::supervisor",
                    event = "supervisor.network.removed",
                    network = %network,
                    "the local Worker network was removed"
                ),
                Err(error) => tracing::warn!(
                    target: "neha::supervisor",
                    event = "supervisor.network.remove_failed",
                    network = %network,
                    error_message = %error,
                    "the local Worker network could not be removed"
                ),
            }
        }
    }
}

/// One startup refusal, already phrased for the operator.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StartupError(String);

impl From<ConfigError> for StartupError {
    fn from(error: ConfigError) -> Self {
        Self(error.to_string())
    }
}

impl From<DockerError> for StartupError {
    fn from(error: DockerError) -> Self {
        Self(error.to_string())
    }
}

/// Starts the Docker Supervisor in Local or Standalone mode.
///
/// Docker is probed first against the mode's required API floor (`1.45` for
/// Local and shared-volume `Subpath` modes, `1.43` for Standalone host bind
/// mounts): an unreachable or too-old engine is a startup refusal, never a
/// degraded mode.
pub async fn start(config: Config) -> Result<Running, StartupError> {
    let config = config.validate()?;
    let admission = config.admission_settings();
    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.admission",
        mode = config.mode.as_str(),
        max_active = admission.max_active.unwrap_or(0),
        max_queue = admission.max_queue,
        max_active_source = admission.max_active_source.as_str(),
        "the Hosted Worker admission limits are effective"
    );
    let home = home_directory();
    let api_version = config.storage.api_version();
    let min_api = config.storage.minimum_api_version();
    let preferred_api = config.storage.preferred_api_version();
    let ConnectedDocker { client, version } = crate::docker::connect_with_version(
        config.docker_host.as_deref(),
        home.as_deref(),
        api_version,
    )
    .await
    .map_err(StartupError::from)?;
    let negotiated_api = version
        .negotiate_api_version(min_api, preferred_api)
        .map_err(StartupError)?;
    let client = client.with_api_version(negotiated_api);
    client.ping_daemon().await.map_err(StartupError::from)?;
    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.docker",
        mode = config.mode.as_str(),
        docker = %client.origin(),
        api_version = %version.api_version,
        min_api_version = version.min_api_version.as_deref().unwrap_or(""),
        client_api = client.api_version(),
        engine_version = version.version.as_deref().unwrap_or(""),
        "the Docker daemon answered"
    );
    let client = Arc::new(client);
    let worker_bin = match config.worker_bin_image.as_deref() {
        Some(image) => {
            let worker_bin = worker_bin::prepare(client.as_ref(), image, config.pull_missing)
                .await
                .map_err(|error| StartupError(error.to_string()))?;
            tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.worker_bin.installed",
                image = %worker_bin.image,
                volume = %worker_bin.volume,
                "the Worker binary image was installed into its read-only volume"
            );
            Some(worker_bin)
        }
        None => None,
    };

    match config.mode {
        RuntimeMode::Local => start_local(config, client, admission, worker_bin).await,
        RuntimeMode::Standalone => start_standalone(config, client, admission, worker_bin).await,
    }
}

async fn start_local(
    config: Config,
    client: Arc<crate::docker::HttpDocker>,
    admission: AdmissionSettings,
    worker_bin: Option<WorkerBin>,
) -> Result<Running, StartupError> {
    let platform = platform::current();
    let (gateway, created_network) = match platform {
        Platform::Linux => {
            let (gateway, created) = ensure_network(client.as_ref(), &config.network).await?;
            (gateway, created.then(|| config.network.clone()))
        }
        _ => (None, None),
    };
    let plan = platform::bridge_plan(platform, &config.network, gateway, config.bridge_bind)
        .map_err(StartupError)?;

    let supervisor_listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(|error| StartupError(format!("cannot listen on {}: {error}", config.bind)))?;
    let supervisor_addr = supervisor_listener
        .local_addr()
        .map_err(|error| StartupError(format!("cannot read the control API address: {error}")))?;
    let bridge_listener =
        tokio::net::TcpListener::bind(SocketAddr::new(plan.bind, config.bridge_port))
            .await
            .map_err(|error| {
                StartupError(format!(
                    "cannot listen on {}:{}: {error}",
                    plan.bind, config.bridge_port
                ))
            })?;
    let bridge_addr = bridge_listener
        .local_addr()
        .map_err(|error| StartupError(format!("cannot read the bridge address: {error}")))?;

    let registration = Arc::new(RwLock::new(None::<LocalSpace>));
    let settings = Settings {
        mode: RuntimeMode::Local,
        image: config.image,
        worker_bin,
        image_allowlist: config.image_allowlist.clone(),
        pull_missing: config.pull_missing,
        storage: config.storage,
        network: plan.network,
        egress: None,
        extra_hosts: plan.extra_hosts,
        bridge_port: bridge_addr.port(),
        space_url: None,
        public_host: None,
        resources: config.resources,
        max_active: admission.max_active,
        max_queue: Some(admission.max_queue),
    };
    let supervisor = Arc::new(Supervisor::new(
        client.clone(),
        settings,
        Arc::clone(&registration),
    ));
    // The active Worker set starts from what Docker already runs, so a
    // restarting Supervisor counts pre-existing Workers before serving.
    supervisor.sync_active_workers().await;
    supervisor.recover_transfers().await;
    let bridge = BridgeState::new(registration)
        .map_err(|error| StartupError(format!("the bridge client cannot be built: {error}")))?;
    let bridge = Arc::new(bridge);
    let http = supervisor_router(Arc::new(AppState::new(
        Arc::clone(&supervisor),
        config.token,
    )));

    let (shutdown, _) = watch::channel(false);
    let mut tasks = Vec::with_capacity(3);
    let reconcile_supervisor = Arc::clone(&supervisor);
    let reconcile_shutdown = shutdown.subscribe();
    let reconcile_task = tokio::spawn(async move {
        reconcile_supervisor
            .reconcile_active_workers(reconcile_shutdown, ACTIVE_RECONCILE_INTERVAL)
            .await;
    });
    tasks.push(reconcile_task);
    let supervisor_shutdown = shutdown.subscribe();
    let http_task = tokio::spawn(async move {
        if let Err(error) = axum::serve(supervisor_listener, http)
            .with_graceful_shutdown(stop_signal(supervisor_shutdown))
            .await
        {
            tracing::error!(
                target: "neha::supervisor",
                event = "supervisor.server.failed",
                error_message = %error,
                "the control API stopped"
            );
        }
    });
    tasks.push(http_task);
    let bridge_shutdown = shutdown.subscribe();
    let bridge_task = tokio::spawn(async move {
        if let Err(error) = axum::serve(
            bridge_listener,
            crate::bridge::router(bridge).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(stop_signal(bridge_shutdown))
        .await
        {
            tracing::error!(
                target: "neha::supervisor",
                event = "supervisor.bridge.failed",
                error_message = %error,
                "the bridge stopped"
            );
        }
    });
    tasks.push(bridge_task);

    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.start",
        mode = RuntimeMode::Local.as_str(),
        supervisor = %supervisor_addr,
        bridge = %bridge_addr,
        "the local Supervisor is listening"
    );
    Ok(Running {
        supervisor_addr,
        bridge_addr: Some(bridge_addr),
        mode: RuntimeMode::Local,
        docker: client,
        supervisor,
        created_network,
        shutdown,
        tasks,
    })
}

async fn start_standalone(
    config: Config,
    client: Arc<crate::docker::HttpDocker>,
    admission: AdmissionSettings,
    worker_bin: Option<WorkerBin>,
) -> Result<Running, StartupError> {
    let supervisor_listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .map_err(|error| StartupError(format!("cannot listen on {}: {error}", config.bind)))?;
    let supervisor_addr = supervisor_listener
        .local_addr()
        .map_err(|error| StartupError(format!("cannot read the control API address: {error}")))?;

    let egress = config.standalone.egress;
    let network = config.standalone.selected_network().to_owned();
    if egress == EgressMode::Open {
        tracing::warn!(
            target: "neha::supervisor",
            event = "supervisor.worker.egress.open",
            network = %network,
            "NEHA_WORKER_EGRESS=open runs Workers without the private-network and metadata guard; use auto unless a Worker must reach the LAN"
        );
    }
    let settings = Settings {
        mode: RuntimeMode::Standalone,
        image: config.image,
        worker_bin,
        image_allowlist: config.image_allowlist.clone(),
        pull_missing: config.pull_missing,
        storage: config.storage,
        network,
        egress: Some(egress),
        extra_hosts: Vec::new(),
        bridge_port: 0,
        space_url: Some(config.standalone.space_url),
        public_host: config.standalone.public_host,
        resources: config.resources,
        max_active: admission.max_active,
        max_queue: Some(admission.max_queue),
    };
    let supervisor = Arc::new(Supervisor::new(
        client.clone(),
        settings,
        Arc::new(RwLock::new(None)),
    ));
    supervisor.sync_active_workers().await;
    supervisor.recover_transfers().await;
    let http = supervisor_router(Arc::new(AppState::new(
        Arc::clone(&supervisor),
        config.token,
    )));

    let (shutdown, _) = watch::channel(false);
    let reconcile_supervisor = Arc::clone(&supervisor);
    let reconcile_shutdown = shutdown.subscribe();
    let reconcile_task = tokio::spawn(async move {
        reconcile_supervisor
            .reconcile_active_workers(reconcile_shutdown, ACTIVE_RECONCILE_INTERVAL)
            .await;
    });
    let supervisor_shutdown = shutdown.subscribe();
    let http_task = tokio::spawn(async move {
        if let Err(error) = axum::serve(supervisor_listener, http)
            .with_graceful_shutdown(stop_signal(supervisor_shutdown))
            .await
        {
            tracing::error!(
                target: "neha::supervisor",
                event = "supervisor.server.failed",
                error_message = %error,
                "the control API stopped"
            );
        }
    });

    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.start",
        mode = RuntimeMode::Standalone.as_str(),
        egress = egress.as_str(),
        supervisor = %supervisor_addr,
        "the Standalone Supervisor is listening"
    );
    Ok(Running {
        supervisor_addr,
        bridge_addr: None,
        mode: RuntimeMode::Standalone,
        docker: client,
        supervisor,
        created_network: None,
        shutdown,
        tasks: vec![http_task, reconcile_task],
    })
}

async fn stop_signal(mut receiver: watch::Receiver<bool>) {
    loop {
        if *receiver.borrow_and_update() {
            return;
        }
        if receiver.changed().await.is_err() {
            return;
        }
    }
}

/// Returns the network's gateway, creating the network on first start.
async fn ensure_network(
    docker: &dyn Docker,
    network: &str,
) -> Result<(Option<IpAddr>, bool), StartupError> {
    let path = format!("/networks/{}", encode_component(network));
    match docker.call(DockerRequest::get(&path)).await {
        Ok(value) => {
            let gateway = gateway_from_network(&value).ok_or_else(|| {
                StartupError(format!(
                    "the Docker network {network:?} has no gateway; remove it so the Supervisor can recreate it"
                ))
            })?;
            Ok((Some(gateway), false))
        }
        Err(error) if error.is_not_found() => {
            // `CheckDuplicate` was deprecated in Docker API 1.44 (the daemon
            // enforces duplicate-name checks by default).
            let body = serde_json::json!({
                "Name": network,
                "Driver": "bridge",
                "Labels": {"neha.local.supervisor": "1"},
            });
            docker
                .call(DockerRequest::post("/networks/create").json(body))
                .await?;
            let value = docker
                .call(DockerRequest::get(&path))
                .await
                .map_err(StartupError::from)?;
            let gateway = gateway_from_network(&value).ok_or_else(|| {
                StartupError(format!("the new Docker network {network:?} has no gateway"))
            })?;
            tracing::info!(
                target: "neha::supervisor",
                event = "supervisor.network.created",
                network = %network,
                gateway = %gateway,
                "the local Worker network was created"
            );
            Ok((Some(gateway), true))
        }
        Err(error) => Err(StartupError::from(error)),
    }
}

fn home_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::extract::Request;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;
    use crate::config::{DEFAULT_STANDALONE_IMAGE, StorageBackend};

    #[tokio::test]
    async fn standalone_bind_mode_accepts_api_1_43_skips_bridge_and_keeps_workers_on_shutdown() {
        let recorded = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let calls = Arc::clone(&recorded);
        let app = Router::new().fallback(any(move |request: Request| {
            let calls = Arc::clone(&calls);
            async move {
                let method = request.method().as_str().to_owned();
                let path = request.uri().path().to_owned();
                calls.lock().unwrap().push((method, path.clone()));
                if path == "/version" {
                    return (
                        StatusCode::OK,
                        Json(json!({"ApiVersion": "1.43", "Version": "24.0.9"})),
                    );
                }
                if path == "/v1.43/_ping" {
                    return (StatusCode::OK, Json(json!("OK")));
                }
                (StatusCode::NOT_FOUND, Json(json!({"message": "not found"})))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let docker_addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        #[cfg(unix)]
        let _host_data = tempfile::TempDir::new().unwrap();
        #[cfg(unix)]
        let missing_host_data = _host_data.path().join("does-not-exist-on-supervisor");
        #[cfg(not(unix))]
        let missing_host_data = PathBuf::from("/nonexistent/does-not-exist-on-supervisor");
        let workspaces = tempfile::TempDir::new().unwrap();
        let spaces = tempfile::TempDir::new().unwrap();

        let config = Config {
            mode: RuntimeMode::Standalone,
            token: "secret".to_owned(),
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            image: DEFAULT_STANDALONE_IMAGE.to_owned(),
            pull_missing: false,
            storage: StorageBackend::HostBind {
                host_data_dir: missing_host_data.clone(),
                workspaces_dir: workspaces.path().to_path_buf(),
                spaces_dir: spaces.path().to_path_buf(),
            },
            docker_host: Some(format!("http://{docker_addr}")),
            ..Config::default()
        };

        let running = start(config).await.unwrap();
        assert!(running.bridge_addr.is_none());
        #[cfg(unix)]
        assert!(
            !missing_host_data.exists(),
            "startup must never create NEHA_HOST_DATA_DIR"
        );

        running.shutdown().await;
        server.abort();

        let calls = recorded.lock().unwrap();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert_eq!(calls[0], ("GET".to_owned(), "/version".to_owned()));
        assert_eq!(calls[1], ("GET".to_owned(), "/v1.43/_ping".to_owned()));
        assert_eq!(calls[2].0, "GET");
        assert!(calls[2].1.contains("/containers/json"), "{calls:?}");
        assert_eq!(calls[3].0, "GET");
        assert!(calls[3].1.contains("/containers/json"), "{calls:?}");
        assert!(
            calls.iter().all(|(method, path)| {
                path == "/version"
                    || path == "/v1.43/_ping"
                    || (method == "GET" && path.contains("/containers/json"))
            }),
            "Standalone startup/shutdown must not create or delete networks or stop Workers: {calls:?}"
        );
    }

    #[tokio::test]
    async fn standalone_bind_mode_negotiates_api_for_docker_29_min_api_1_44() {
        let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
        let calls = Arc::clone(&recorded);
        let app = Router::new().fallback(any(move |request: Request| {
            let calls = Arc::clone(&calls);
            async move {
                let path = request.uri().path().to_owned();
                calls.lock().unwrap().push(path.clone());
                if path == "/version" {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "ApiVersion": "1.52",
                            "MinAPIVersion": "1.44",
                            "Version": "29.1.3",
                        })),
                    );
                }
                if path.starts_with("/v1.43/") {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "message": "client version 1.43 is too old. Minimum supported API version is 1.44"
                        })),
                    );
                }
                if path == "/v1.45/_ping" {
                    return (StatusCode::OK, Json(json!("OK")));
                }
                if path == "/v1.45/containers/json" {
                    return (StatusCode::OK, Json(json!([])));
                }
                (StatusCode::NOT_FOUND, Json(json!({"message": "not found"})))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let docker_addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let host_data = tempfile::TempDir::new().unwrap();
        let workspaces = tempfile::TempDir::new().unwrap();
        let spaces = tempfile::TempDir::new().unwrap();
        let config = Config {
            mode: RuntimeMode::Standalone,
            token: "secret".to_owned(),
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            image: DEFAULT_STANDALONE_IMAGE.to_owned(),
            pull_missing: false,
            storage: StorageBackend::HostBind {
                host_data_dir: host_data.path().to_path_buf(),
                workspaces_dir: workspaces.path().to_path_buf(),
                spaces_dir: spaces.path().to_path_buf(),
            },
            docker_host: Some(format!("http://{docker_addr}")),
            ..Config::default()
        };

        let running = start(config).await.expect("Docker 29 bind mode starts");
        assert_eq!(running.docker.api_version(), "v1.45");
        running.shutdown().await;
        server.abort();

        let calls = recorded.lock().unwrap();
        assert!(
            calls.iter().any(|path| path == "/v1.45/_ping"),
            "startup must verify negotiated version with /_ping: {calls:?}"
        );
        assert!(
            calls.iter().all(|path| !path.starts_with("/v1.43/")),
            "Docker 29 must never receive /v1.43 requests: {calls:?}"
        );
    }

    #[tokio::test]
    async fn startup_scans_active_workers_before_serving() {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let calls = Arc::clone(&recorded);
        let app = Router::new().fallback(any(move |request: Request| {
            let calls = Arc::clone(&calls);
            async move {
                let path = request.uri().path().to_owned();
                calls.lock().unwrap().push(path.clone());
                if path == "/version" {
                    (
                        StatusCode::OK,
                        Json(json!({"ApiVersion": "1.43", "Version": "24.0.9"})),
                    )
                } else if path == "/v1.43/_ping" {
                    (StatusCode::OK, Json(json!("OK")))
                } else if path.ends_with("/containers/json") {
                    (
                        StatusCode::OK,
                        Json(json!([
                            {
                                "Id": "one",
                                "State": "running",
                                "Labels": {
                                    "neha.worker": "1",
                                    "neha.computer": "01a22339-d491-72c4-96c4-aa076e308e2e",
                                },
                            },
                            {
                                "Id": "two",
                                "State": "created",
                                "Labels": {
                                    "neha.worker": "1",
                                    "neha.computer": "01a22339-d491-72c4-96c4-aa076e308e2d",
                                },
                            },
                            {
                                "Id": "three",
                                "State": "exited",
                                "Labels": {
                                    "neha.worker": "1",
                                    "neha.computer": "01a22339-d491-72c4-96c4-aa076e308e2c",
                                },
                            },
                            {
                                "Id": "local",
                                "State": "running",
                                "Labels": {
                                    "neha.worker": "1",
                                    "neha.local.supervisor": "1",
                                    "neha.computer": "01a22339-d491-72c4-96c4-aa076e308e2f",
                                },
                            },
                        ])),
                    )
                } else {
                    (StatusCode::NOT_FOUND, Json(json!({"message": "not found"})))
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let docker_addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let workspaces = tempfile::TempDir::new().unwrap();
        let spaces = tempfile::TempDir::new().unwrap();
        let host_data = tempfile::TempDir::new().unwrap();
        let config = Config {
            mode: RuntimeMode::Standalone,
            token: "secret".to_owned(),
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            image: DEFAULT_STANDALONE_IMAGE.to_owned(),
            pull_missing: false,
            storage: StorageBackend::HostBind {
                host_data_dir: host_data.path().to_path_buf(),
                workspaces_dir: workspaces.path().to_path_buf(),
                spaces_dir: spaces.path().to_path_buf(),
            },
            docker_host: Some(format!("http://{docker_addr}")),
            ..Config::default()
        };

        let running = start(config).await.unwrap();
        // Running Workers are active; created and exited Workers and
        // Local-owned containers are not part of this deployment's active set.
        assert_eq!(running.supervisor.observed_active(), 1);
        assert!(running.supervisor.capacity_snapshot().limit.is_some());
        running.shutdown().await;
        server.abort();
        assert!(
            recorded
                .lock()
                .unwrap()
                .iter()
                .any(|path| path.ends_with("/containers/json")),
            "startup lists Docker's containers before serving"
        );
    }

    #[tokio::test]
    async fn standalone_volume_mode_refuses_api_1_44_and_accepts_1_45() {
        for (version, should_succeed) in [("1.43", false), ("1.44", false), ("1.45", true)] {
            let app = Router::new().fallback(any(move || async move {
                (
                    StatusCode::OK,
                    Json(json!({"ApiVersion": version, "Version": "26.0.0"})),
                )
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let docker_addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

            let workspaces = tempfile::TempDir::new().unwrap();
            let spaces = tempfile::TempDir::new().unwrap();
            let config = Config {
                mode: RuntimeMode::Standalone,
                token: "secret".to_owned(),
                bind: SocketAddr::from(([127, 0, 0, 1], 0)),
                image: DEFAULT_STANDALONE_IMAGE.to_owned(),
                pull_missing: false,
                storage: StorageBackend::SharedVolumeSubpath {
                    workspaces_volume: Some("neha-workspaces".to_owned()),
                    spaces_volume: Some("neha-spaces".to_owned()),
                    workspaces_dir: workspaces.path().to_path_buf(),
                    spaces_dir: spaces.path().to_path_buf(),
                },
                docker_host: Some(format!("http://{docker_addr}")),
                ..Config::default()
            };

            let result = start(config).await;
            assert_eq!(
                result.is_ok(),
                should_succeed,
                "Docker API {version} expectation failed"
            );
            if let Ok(running) = result {
                running.shutdown().await;
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn startup_refuses_a_missing_worker_binary_image_before_serving() {
        let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
        let calls = Arc::clone(&recorded);
        let app = Router::new().fallback(any(move |request: Request| {
            let calls = Arc::clone(&calls);
            async move {
                let path = request.uri().path().to_owned();
                calls.lock().unwrap().push(path.clone());
                if path == "/version" {
                    return (
                        StatusCode::OK,
                        Json(json!({"ApiVersion": "1.43", "Version": "24.0.9"})),
                    );
                }
                if path.ends_with("/_ping") {
                    return (StatusCode::OK, Json(json!("OK")));
                }
                if path.contains("/images/") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({"message": "no such image"})),
                    );
                }
                (StatusCode::NOT_FOUND, Json(json!({"message": "not found"})))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let docker_addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let host_data = tempfile::TempDir::new().unwrap();
        let workspaces = tempfile::TempDir::new().unwrap();
        let spaces = tempfile::TempDir::new().unwrap();
        let config = Config {
            mode: RuntimeMode::Standalone,
            token: "secret".to_owned(),
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            image: DEFAULT_STANDALONE_IMAGE.to_owned(),
            worker_bin_image: Some("worker-bin:test".to_owned()),
            pull_missing: false,
            storage: StorageBackend::HostBind {
                host_data_dir: host_data.path().to_path_buf(),
                workspaces_dir: workspaces.path().to_path_buf(),
                spaces_dir: spaces.path().to_path_buf(),
            },
            docker_host: Some(format!("http://{docker_addr}")),
            ..Config::default()
        };

        let error = match start(config).await {
            Ok(_) => panic!("a missing Worker binary image must refuse startup"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("not available"), "{error}");
        assert!(
            recorded
                .lock()
                .unwrap()
                .iter()
                .all(|path| !path.contains("/containers/json")),
            "startup must fail before serving or scanning Workers"
        );
        server.abort();
    }
}
