//! The standalone Neha relay server binary.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use neha_relay::config::{DEFAULT_MAX_ACTIVE_TUNNELS, generate_token, load};
use neha_relay::server;

#[derive(Parser)]
#[command(
    name = "neha-relay",
    version,
    about = "Neha Local Relay: a stateless WebSocket/Yamux tunnel server"
)]
struct Cli {
    /// Path to relay.toml; defaults to NEHA_RELAY_CONFIG or ./relay.toml when present.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the relay server (the default).
    Serve,
    /// Invite token commands.
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
}

#[derive(Subcommand)]
enum TokenCommand {
    /// Generate an invite token and the tokens.toml entry for its hash.
    Generate {
        /// Operator-facing label, such as the person's name.
        #[arg(long)]
        label: String,
        /// How many distinct tunnels the token may hold at once.
        #[arg(long, default_value_t = DEFAULT_MAX_ACTIVE_TUNNELS)]
        max_active_tunnels: usize,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("neha-relay: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn,neha::relay=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    match cli.command {
        Some(Command::Token {
            command:
                TokenCommand::Generate {
                    label,
                    max_active_tunnels,
                },
        }) => {
            let generated = generate_token(&label, max_active_tunnels)?;
            println!("Invite token (shown once; give it to the laptop):");
            println!("{}", generated.token);
            println!();
            println!("Add to tokens.toml:");
            print!("{}", generated.entry);
            Ok(())
        }
        Some(Command::Serve) | None => {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;
            runtime.block_on(serve(cli.config.as_deref()))
        }
    }
}

async fn serve(config_path: Option<&std::path::Path>) -> Result<(), Box<dyn std::error::Error>> {
    let config = load(config_path)?;
    let relay = server::start(config).await?;
    eprintln!(
        "neha-relay listening on http://{} (internal http://{})",
        relay.public_addr(),
        relay.internal_addr()
    );
    shutdown_signal().await;
    relay.shutdown().await;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                let _ = signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
