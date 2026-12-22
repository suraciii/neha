//! The standalone self-hosted Neha P2P relay.
//!
//! Reads `--config <path>` (a TOML file described by
//! [`neha_p2p::relay::RelayFileConfig`]), starts the embedded `iroh-relay` 1.7
//! server with relay protocol v3, and waits for Ctrl-C. Logs go to stderr;
//! listening addresses go to stdout. Tokens, tickets and private keys are
//! never printed.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use neha_p2p::relay::{RelayError, RelayFileConfig, spawn_relay};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "neha-p2p-relay",
    version,
    about = "Self-hosted Neha P2P relay (iroh-relay protocol v3)"
)]
struct Cli {
    /// Path to the relay TOML configuration file.
    #[arg(long, short = 'c')]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("neha-p2p-relay: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<(), RelayError> {
    let config = RelayFileConfig::load(&cli.config)?;
    let (mut server, relay_urls) = spawn_relay(&config).await?;
    for url in &relay_urls {
        println!("relay url: {url}");
    }
    if let Some(addr) = server.http_addr() {
        println!("http listening: {addr}");
    }
    if let Some(addr) = server.https_addr() {
        println!("https listening: {addr}");
    }
    if let Some(addr) = server.quic_addr() {
        println!("quic address discovery listening: {addr}");
    }
    let outcome = tokio::select! {
        biased;
        _ = shutdown_signal() => Ok(()),
        joined = server.join() => match joined {
            Ok(Ok(())) => Err(RelayError::Config(
                "the relay supervisor stopped unexpectedly".to_string(),
            )),
            Ok(Err(error)) => Err(RelayError::Config(format!(
                "the relay supervisor stopped: {error}"
            ))),
            Err(error) => Err(RelayError::Config(format!(
                "the relay task failed: {error}"
            ))),
        },
    };
    server
        .shutdown()
        .await
        .map_err(|error| RelayError::Config(format!("relay shutdown failed: {error}")))?;
    outcome
}

/// Resolves on Ctrl-C or, on Unix, SIGTERM (what `docker stop` sends).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
