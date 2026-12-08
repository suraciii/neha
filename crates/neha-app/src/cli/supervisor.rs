//! The `neha supervisor` command: the local Docker Worker backend.
//!
//! A Local Space has no Docker socket. This command owns one and exposes the
//! same `/v1/workers` contract a containerized Hosted Deployment uses, plus the
//! loopback bridge a Worker needs to reach this machine's Space.

use std::net::IpAddr;

use anyhow::{Context as _, Result};
use clap::Args;
use neha_supervisor_docker::config::{
    DEFAULT_BRIDGE_PORT, DEFAULT_NETWORK, DEFAULT_PORT, DEFAULT_VOLUME_PREFIX, default_image,
    parse_bind,
};
use neha_supervisor_docker::{Config, Resources};

use crate::signals;

/// The local Supervisor's settings.
#[derive(Args)]
pub(super) struct Supervisor {
    /// The Bearer token the Space presents; also NEHA_SUPERVISOR_TOKEN.
    #[arg(long, env = "NEHA_SUPERVISOR_TOKEN", hide_env_values = true)]
    pub(super) token: Option<String>,
    /// The loopback address of the control API.
    #[arg(long, env = "NEHA_SUPERVISOR_BIND", default_value = "127.0.0.1:8787")]
    pub(super) bind: String,
    /// The bridge address; the Docker bridge gateway on Linux, loopback
    /// everywhere else.
    #[arg(long, env = "NEHA_BRIDGE_BIND")]
    pub(super) bridge_bind: Option<String>,
    /// The bridge port; 0 picks a free one.
    #[arg(
        long,
        env = "NEHA_BRIDGE_PORT",
        default_value_t = DEFAULT_BRIDGE_PORT
    )]
    pub(super) bridge_port: u16,
    /// The Worker image; also NEHA_WORKER_IMAGE.
    #[arg(long, env = "NEHA_WORKER_IMAGE")]
    pub(super) image: Option<String>,
    /// The prefix of each Computer's Workspace volume.
    #[arg(
        long,
        env = "NEHA_WORKER_VOLUME_PREFIX",
        default_value = DEFAULT_VOLUME_PREFIX
    )]
    pub(super) volume_prefix: String,
    /// The Docker bridge network that holds Workers on Linux.
    #[arg(
        long,
        env = "NEHA_LOCAL_SUPERVISOR_NETWORK",
        default_value = DEFAULT_NETWORK
    )]
    pub(super) network: String,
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
    let running = match neha_supervisor_docker::start(config).await {
        Ok(running) => running,
        Err(error) => fatal(error),
    };
    // The desktop launcher reads these lines; keep each one a single token.
    println!(
        "supervisor: listening on http://{}",
        running.supervisor_addr
    );
    println!(
        "supervisor: bridge listening on http://{}",
        running.bridge_addr
    );
    let reason = stop
        .wait()
        .await
        .context("cannot listen for a stop signal")?;
    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.stop",
        reason = %reason,
        "the local Supervisor is stopping"
    );
    running.shutdown().await;
    Ok(())
}

pub(super) fn config(command: Supervisor) -> Result<Config, String> {
    let bind = parse_bind(&command.bind, DEFAULT_PORT).map_err(|error| error.to_string())?;
    let bridge_bind = command
        .bridge_bind
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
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
    Config {
        token: command.token.unwrap_or_default(),
        bind,
        bridge_bind,
        bridge_port: command.bridge_port,
        image: command.image.unwrap_or_else(default_image),
        volume_prefix: command.volume_prefix,
        network: command.network,
        resources,
        docker_host: command.docker_host,
    }
    .validate()
    .map_err(|error| error.to_string())
}

/// Reports a startup refusal with the exit code the desktop launcher expects.
fn fatal(error: impl std::fmt::Display) -> ! {
    eprintln!("supervisor: {error}");
    std::process::exit(2);
}
