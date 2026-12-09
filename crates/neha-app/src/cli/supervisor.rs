//! The `neha supervisor` command: the Docker Worker backend (Local and Standalone).
//!
//! A Space has no Docker socket. This command owns one and exposes the
//! `/v1/workers` control contract. By default it runs in `local` mode for a
//! desktop Local Space (loopback control API + loopback/gateway bridge +
//! per-Computer volumes); `--mode standalone` / `NEHA_SUPERVISOR_MODE=standalone`
//! runs the containerized/single-host Standalone Supervisor with host-bind or
//! shared-volume `Subpath` storage and egress network selection.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use clap::Args;
use neha_supervisor_docker::config::{
    DEFAULT_BRIDGE_PORT, DEFAULT_INTERNAL_NETWORK, DEFAULT_NETWORK, DEFAULT_PORT,
    DEFAULT_PUBLIC_NETWORK, DEFAULT_SPACE_URL, DEFAULT_SPACES_DIR, DEFAULT_STANDALONE_IMAGE,
    DEFAULT_VOLUME_PREFIX, DEFAULT_WORKSPACES_DIR, default_image, parse_bind,
};
use neha_supervisor_docker::{
    Config, EgressMode, Resources, RuntimeMode, StandaloneConfig, StorageBackend,
};

use crate::signals;

/// The Docker Supervisor's settings.
#[derive(Args)]
pub(super) struct Supervisor {
    /// Runtime mode: `local` (default) or `standalone`.
    #[arg(long, env = "NEHA_SUPERVISOR_MODE", default_value = "local")]
    pub(super) mode: String,
    /// The Bearer token the Space presents; also NEHA_SUPERVISOR_TOKEN.
    #[arg(long, env = "NEHA_SUPERVISOR_TOKEN", hide_env_values = true)]
    pub(super) token: Option<String>,
    /// Control API bind address (`IP` or `IP:PORT`). Defaults to `127.0.0.1`
    /// in Local mode and `0.0.0.0` in Standalone mode.
    #[arg(long, env = "NEHA_SUPERVISOR_BIND")]
    pub(super) bind: Option<String>,
    /// Control API port when `--bind` / `NEHA_SUPERVISOR_BIND` omits one.
    #[arg(long, env = "NEHA_SUPERVISOR_PORT", default_value_t = DEFAULT_PORT)]
    pub(super) port: u16,
    /// The Local bridge address; the Docker bridge gateway on Linux, loopback
    /// everywhere else.
    #[arg(long, env = "NEHA_BRIDGE_BIND")]
    pub(super) bridge_bind: Option<String>,
    /// The Local bridge port; 0 picks a free one.
    #[arg(
        long,
        env = "NEHA_BRIDGE_PORT",
        default_value_t = DEFAULT_BRIDGE_PORT
    )]
    pub(super) bridge_port: u16,
    /// The Worker image; also NEHA_WORKER_IMAGE.
    #[arg(long, env = "NEHA_WORKER_IMAGE")]
    pub(super) image: Option<String>,
    /// Whether to pull missing Worker images automatically (defaults to true in
    /// Local mode, false in Standalone mode).
    #[arg(
        long,
        env = "NEHA_WORKER_PULL_MISSING",
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub(super) pull_missing: Option<bool>,
    /// The prefix of each Computer's Workspace volume (Local mode).
    #[arg(
        long,
        env = "NEHA_WORKER_VOLUME_PREFIX",
        default_value = DEFAULT_VOLUME_PREFIX
    )]
    pub(super) volume_prefix: String,
    /// The Docker bridge network that holds Local Workers on Linux.
    #[arg(
        long,
        env = "NEHA_LOCAL_SUPERVISOR_NETWORK",
        default_value = DEFAULT_NETWORK
    )]
    pub(super) network: String,
    /// Internal URL Standalone Workers dial to reach the Space.
    #[arg(long, env = "NEHA_SPACE_URL", default_value = DEFAULT_SPACE_URL)]
    pub(super) space_url: String,
    /// Optional public deployment host in Standalone mode.
    #[arg(long, env = "NEHA_PUBLIC_HOST")]
    pub(super) public_host: Option<String>,
    /// Internal-only Docker network for Standalone restricted egress.
    #[arg(
        long,
        env = "NEHA_WORKER_INTERNAL_NETWORK",
        default_value = DEFAULT_INTERNAL_NETWORK
    )]
    pub(super) internal_network: String,
    /// Public-egress Docker worker network for Standalone `auto`/`open` egress.
    #[arg(
        long,
        env = "NEHA_WORKER_PUBLIC_NETWORK",
        default_value = DEFAULT_PUBLIC_NETWORK
    )]
    pub(super) public_network: String,
    /// Worker egress policy in Standalone mode: `auto`, `open`, or `restricted`.
    #[arg(long, env = "NEHA_WORKER_EGRESS", default_value = "auto")]
    pub(super) worker_egress: String,
    /// Absolute host path to the deployment data directory (Standalone bind mode).
    #[arg(long, env = "NEHA_HOST_DATA_DIR")]
    pub(super) host_data_dir: Option<String>,
    /// Container path where single-Space Workspaces are mounted (Standalone).
    #[arg(
        long,
        env = "NEHA_CONTAINER_WORKSPACES_DIR",
        default_value = DEFAULT_WORKSPACES_DIR
    )]
    pub(super) workspaces_dir: PathBuf,
    /// Container path where multi-Space Spaces are mounted (Standalone).
    #[arg(
        long,
        env = "NEHA_CONTAINER_SPACES_DIR",
        default_value = DEFAULT_SPACES_DIR
    )]
    pub(super) spaces_dir: PathBuf,
    /// Shared Docker named volume holding single-Space Workspaces (Standalone).
    #[arg(long, env = "NEHA_WORKSPACES_VOLUME")]
    pub(super) workspaces_volume: Option<String>,
    /// Shared Docker named volume holding multi-Space Workspaces (Standalone).
    #[arg(long, env = "NEHA_SPACES_VOLUME")]
    pub(super) spaces_volume: Option<String>,
    /// vCPUs per Worker.
    #[arg(long, env = "NEHA_WORKER_CPUS", default_value_t = 2.0)]
    pub(super) cpus: f64,
    /// Memory per Worker, such as 2g.
    #[arg(long, env = "NEHA_WORKER_MEMORY", default_value = "2g")]
    pub(super) memory: String,
    /// Processes and threads per Worker.
    #[arg(long, env = "NEHA_WORKER_PIDS", default_value_t = 2048)]
    pub(super) pids: i64,
    /// `/dev/shm` per Worker, such as 256m.
    #[arg(long, env = "NEHA_WORKER_SHM_SIZE", default_value = "256m")]
    pub(super) shm_size: String,
    /// The Docker endpoint; defaults to probing the well-known sockets.
    #[arg(long, env = "DOCKER_HOST")]
    pub(super) docker_host: Option<String>,
}

pub(super) async fn run(command: Supervisor) -> Result<()> {
    // Register the stop signals before a listener binds, as `neha serve` does:
    // a termination request that arrives during startup must still be queued.
    let mut stop = signals::Stop::install().context("cannot listen for a stop signal")?;
    let config = match config(command) {
        Ok(config) => config,
        Err(error) => fatal(error),
    };
    let mode = config.mode;
    let running = match neha_supervisor_docker::start(config).await {
        Ok(running) => running,
        Err(error) => fatal(error),
    };
    // The desktop launcher reads these lines in Local mode; keep each one a single token.
    println!(
        "supervisor: listening on http://{}",
        running.supervisor_addr
    );
    if let Some(bridge_addr) = running.bridge_addr {
        println!("supervisor: bridge listening on http://{bridge_addr}");
    }
    let reason = stop
        .wait()
        .await
        .context("cannot listen for a stop signal")?;
    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.stop",
        mode = mode.as_str(),
        reason = %reason,
        "the Supervisor is stopping"
    );
    running.shutdown().await;
    Ok(())
}

pub(super) fn config(command: Supervisor) -> Result<Config, String> {
    let mode = RuntimeMode::parse(&command.mode).map_err(|error| error.to_string())?;
    let bind = match non_empty(command.bind.as_deref()) {
        Some(value) => parse_bind(value, command.port).map_err(|error| error.to_string())?,
        None => match mode {
            RuntimeMode::Local => SocketAddr::from(([127, 0, 0, 1], command.port)),
            RuntimeMode::Standalone => SocketAddr::from(([0, 0, 0, 0], command.port)),
        },
    };
    let bridge_bind = non_empty(command.bridge_bind.as_deref())
        .map(|value| {
            value
                .parse::<IpAddr>()
                .map_err(|_| format!("{value:?} is not an IP address"))
        })
        .transpose()?;
    let resources = Resources::parse(
        command.cpus,
        &command.memory,
        command.pids,
        &command.shm_size,
    )
    .map_err(|error| error.to_string())?;
    let image = command.image.unwrap_or_else(|| match mode {
        RuntimeMode::Local => default_image(),
        RuntimeMode::Standalone => DEFAULT_STANDALONE_IMAGE.to_owned(),
    });
    let pull_missing = command
        .pull_missing
        .unwrap_or(matches!(mode, RuntimeMode::Local));
    let (storage, standalone) = match mode {
        RuntimeMode::Local => (
            StorageBackend::PerComputerVolume {
                volume_prefix: command.volume_prefix,
            },
            StandaloneConfig::default(),
        ),
        RuntimeMode::Standalone => {
            let egress =
                EgressMode::parse(&command.worker_egress).map_err(|error| error.to_string())?;
            let workspaces_volume =
                non_empty(command.workspaces_volume.as_deref()).map(str::to_owned);
            let spaces_volume = non_empty(command.spaces_volume.as_deref()).map(str::to_owned);
            let storage = if workspaces_volume.is_some() || spaces_volume.is_some() {
                StorageBackend::SharedVolumeSubpath {
                    workspaces_volume,
                    spaces_volume,
                    workspaces_dir: command.workspaces_dir,
                    spaces_dir: command.spaces_dir,
                }
            } else {
                let host_data_dir = non_empty(command.host_data_dir.as_deref())
                    .map(PathBuf::from)
                    .unwrap_or_default();
                StorageBackend::HostBind {
                    host_data_dir,
                    workspaces_dir: command.workspaces_dir,
                    spaces_dir: command.spaces_dir,
                }
            };
            let standalone = StandaloneConfig {
                space_url: command.space_url,
                public_host: non_empty(command.public_host.as_deref()).map(str::to_owned),
                internal_network: command.internal_network,
                public_network: command.public_network,
                egress,
            };
            (storage, standalone)
        }
    };
    Config {
        mode,
        token: command.token.unwrap_or_default(),
        bind,
        bridge_bind,
        bridge_port: command.bridge_port,
        image,
        pull_missing,
        storage,
        network: command.network,
        standalone,
        resources,
        docker_host: non_empty(command.docker_host.as_deref()).map(str::to_owned),
    }
    .validate()
    .map_err(|error| error.to_string())
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Reports a startup refusal with the exit code the desktop launcher expects.
fn fatal(error: impl std::fmt::Display) -> ! {
    eprintln!("supervisor: {error}");
    std::process::exit(2);
}
