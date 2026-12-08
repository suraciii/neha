//! Startup: Docker discovery, the platform's bridge network, and both listeners.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::bridge::{BridgeState, LocalSpace};
use crate::config::{Config, ConfigError};
use crate::docker::{ConnectedDocker, Docker, DockerError, DockerRequest, encode_component};
use crate::http::{AppState, router as supervisor_router};
use crate::platform::{self, Platform, gateway_from_network};
use crate::supervisor::{Settings, Supervisor};

/// A Supervisor that is listening.
pub struct Running {
    /// The control API's address.
    pub supervisor_addr: SocketAddr,
    /// The bridge's address.
    pub bridge_addr: SocketAddr,
    docker: Arc<crate::docker::HttpDocker>,
    supervisor: Arc<Supervisor>,
    created_network: Option<String>,
    shutdown: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl Running {
    /// Stops both listeners, parks the Local Space's Workers, and removes the
    /// bridge network this process made.
    ///
    /// Cleanup is idempotent: a network that Docker already removed, or one a
    /// Worker still uses, is left alone. A Worker left running after the Space
    /// and the desktop both stopped would keep retrying a bridge that is gone,
    /// so every Worker of this Local Space is stopped first; its Workspace
    /// volume survives so the next start resumes the same files.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        for task in self.tasks {
            let _ = task.await;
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

/// Starts the control API and the bridge.
///
/// Docker is probed first: an unreachable or too-old engine is a startup
/// refusal, never a degraded mode. The control API binds a loopback address,
/// and the bridge binds a loopback or Docker-bridge address; neither ever
/// binds a wildcard.
pub async fn start(config: Config) -> Result<Running, StartupError> {
    let config = config.validate()?;
    let home = home_directory();
    let ConnectedDocker { client, version } =
        crate::docker::connect(config.docker_host.as_deref(), home.as_deref())
            .await
            .map_err(StartupError::from)?;
    version.require_supported().map_err(StartupError)?;
    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.docker",
        docker = %client.origin(),
        api_version = %version.api_version,
        engine_version = version.version.as_deref().unwrap_or(""),
        "the Docker daemon answered"
    );
    let client = Arc::new(client);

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
        image: config.image,
        volume_prefix: config.volume_prefix,
        network: plan.network,
        extra_hosts: plan.extra_hosts,
        bridge_port: bridge_addr.port(),
        resources: config.resources,
    };
    let supervisor = Arc::new(Supervisor::new(
        client.clone(),
        settings,
        Arc::clone(&registration),
    ));
    let bridge = BridgeState::new(registration)
        .map_err(|error| StartupError(format!("the bridge client cannot be built: {error}")))?;
    let bridge = Arc::new(bridge);
    let http = supervisor_router(Arc::new(AppState::new(
        Arc::clone(&supervisor),
        config.token,
    )));

    let (shutdown, _) = watch::channel(false);
    let mut tasks = Vec::with_capacity(2);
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
        supervisor = %supervisor_addr,
        bridge = %bridge_addr,
        "the local Supervisor is listening"
    );
    Ok(Running {
        supervisor_addr,
        bridge_addr,
        docker: client,
        supervisor,
        created_network,
        shutdown,
        tasks,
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
            let body = serde_json::json!({
                "Name": network,
                "Driver": "bridge",
                "CheckDuplicate": true,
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
