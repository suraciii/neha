//! The Docker Supervisor's command line: the `bin` feature's front end.
//!
//! `neha supervisor` (the desktop app's single binary) and the Standalone
//! container's `neha-supervisor-docker` both parse the same settings here and
//! run the same stop-and-shutdown path, so the two entry points cannot drift.
//! `eng/diagnostics.md` owns the logging contract; this module installs the
//! JSON line shape with the `neha-supervisor` service identity.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser};
use tracing_subscriber::Layer as _;
use tracing_subscriber::Registry;
use tracing_subscriber::filter::{EnvFilter, FilterExt as _, Targets, filter_fn};
use tracing_subscriber::layer::Filter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use crate::config::{
    DEFAULT_BRIDGE_PORT, DEFAULT_INTERNAL_NETWORK, DEFAULT_NETWORK, DEFAULT_PORT,
    DEFAULT_PUBLIC_NETWORK, DEFAULT_SPACE_URL, DEFAULT_SPACES_DIR, DEFAULT_STANDALONE_IMAGE,
    DEFAULT_VOLUME_PREFIX, DEFAULT_WORKSPACES_DIR, default_image, parse_bind,
};
use crate::{Config, EgressMode, Resources, RuntimeMode, StandaloneConfig, StorageBackend};

/// The Docker Supervisor's settings.
#[derive(Args)]
pub struct Supervisor {
    /// Runtime mode: `local` (default) or `standalone`.
    #[arg(long, env = "NEHA_SUPERVISOR_MODE", default_value = "local")]
    pub mode: String,
    /// The Bearer token the Space presents; also NEHA_SUPERVISOR_TOKEN.
    #[arg(long, env = "NEHA_SUPERVISOR_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    /// Control API bind address (`IP` or `IP:PORT`). Defaults to `127.0.0.1`
    /// in Local mode and `0.0.0.0` in Standalone mode.
    #[arg(long, env = "NEHA_SUPERVISOR_BIND")]
    pub bind: Option<String>,
    /// Control API port when `--bind` / `NEHA_SUPERVISOR_BIND` omits one.
    #[arg(long, env = "NEHA_SUPERVISOR_PORT", default_value_t = DEFAULT_PORT)]
    pub port: u16,
    /// The Local bridge address; the Docker bridge gateway on Linux, loopback
    /// everywhere else.
    #[arg(long, env = "NEHA_BRIDGE_BIND")]
    pub bridge_bind: Option<String>,
    /// The Local bridge port; 0 picks a free one.
    #[arg(
        long,
        env = "NEHA_BRIDGE_PORT",
        default_value_t = DEFAULT_BRIDGE_PORT
    )]
    pub bridge_port: u16,
    /// The Worker image; also NEHA_WORKER_IMAGE.
    #[arg(long, env = "NEHA_WORKER_IMAGE")]
    pub image: Option<String>,
    /// Whether to pull missing Worker images automatically (defaults to true in
    /// Local mode, false in Standalone mode).
    #[arg(
        long,
        env = "NEHA_WORKER_PULL_MISSING",
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub pull_missing: Option<bool>,
    /// The prefix of each Computer's Workspace volume (Local mode).
    #[arg(
        long,
        env = "NEHA_WORKER_VOLUME_PREFIX",
        default_value = DEFAULT_VOLUME_PREFIX
    )]
    pub volume_prefix: String,
    /// The Docker bridge network that holds Local Workers on Linux.
    #[arg(
        long,
        env = "NEHA_LOCAL_SUPERVISOR_NETWORK",
        default_value = DEFAULT_NETWORK
    )]
    pub network: String,
    /// Internal URL Standalone Workers dial to reach the Space.
    #[arg(long, env = "NEHA_SPACE_URL", default_value = DEFAULT_SPACE_URL)]
    pub space_url: String,
    /// Optional public deployment host in Standalone mode.
    #[arg(long, env = "NEHA_PUBLIC_HOST")]
    pub public_host: Option<String>,
    /// Internal-only Docker network for Standalone restricted egress.
    #[arg(
        long,
        env = "NEHA_WORKER_INTERNAL_NETWORK",
        default_value = DEFAULT_INTERNAL_NETWORK
    )]
    pub internal_network: String,
    /// Public-egress Docker worker network for Standalone `auto`/`open` egress.
    #[arg(
        long,
        env = "NEHA_WORKER_PUBLIC_NETWORK",
        default_value = DEFAULT_PUBLIC_NETWORK
    )]
    pub public_network: String,
    /// Worker egress policy in Standalone mode: `auto`, `open`, or `restricted`.
    #[arg(long, env = "NEHA_WORKER_EGRESS", default_value = "auto")]
    pub worker_egress: String,
    /// Absolute host path to the deployment data directory (Standalone bind mode).
    #[arg(long, env = "NEHA_HOST_DATA_DIR")]
    pub host_data_dir: Option<String>,
    /// Container path where single-Space Workspaces are mounted (Standalone).
    #[arg(
        long,
        env = "NEHA_CONTAINER_WORKSPACES_DIR",
        default_value = DEFAULT_WORKSPACES_DIR
    )]
    pub workspaces_dir: PathBuf,
    /// Container path where multi-Space Spaces are mounted (Standalone).
    #[arg(
        long,
        env = "NEHA_CONTAINER_SPACES_DIR",
        default_value = DEFAULT_SPACES_DIR
    )]
    pub spaces_dir: PathBuf,
    /// Shared Docker named volume holding single-Space Workspaces (Standalone).
    #[arg(long, env = "NEHA_WORKSPACES_VOLUME")]
    pub workspaces_volume: Option<String>,
    /// Shared Docker named volume holding multi-Space Workspaces (Standalone).
    #[arg(long, env = "NEHA_SPACES_VOLUME")]
    pub spaces_volume: Option<String>,
    /// vCPUs per Worker.
    #[arg(long, env = "NEHA_WORKER_CPUS", default_value_t = 2.0)]
    pub cpus: f64,
    /// Memory per Worker, such as 2g.
    #[arg(long, env = "NEHA_WORKER_MEMORY", default_value = "2g")]
    pub memory: String,
    /// Processes and threads per Worker.
    #[arg(long, env = "NEHA_WORKER_PIDS", default_value_t = 2048)]
    pub pids: i64,
    /// `/dev/shm` per Worker, such as 256m.
    #[arg(long, env = "NEHA_WORKER_SHM_SIZE", default_value = "256m")]
    pub shm_size: String,
    /// The Docker endpoint; defaults to probing the well-known sockets.
    #[arg(long, env = "DOCKER_HOST")]
    pub docker_host: Option<String>,
}

/// The Standalone container's top-level parser.
#[derive(Parser)]
#[command(
    name = "neha-supervisor-docker",
    version,
    about = "The Docker Supervisor for Neha's Hosted Computer Workers"
)]
pub struct Cli {
    #[command(flatten)]
    pub supervisor: Supervisor,
}

impl Cli {
    /// Parses the process arguments and runs the Supervisor.
    pub async fn main() -> ExitCode {
        // The command line is parsed before diagnostics are installed, as
        // `neha` does: `--help`, `--version`, and a clap parse error answer
        // without reading a logging setting, so a typo in `NEHA_LOG_FORMAT`
        // cannot swallow help output.
        let cli = Cli::parse();
        if let Err(error) = init_diagnostics() {
            // A malformed logging setting stops the process before it starts,
            // as `neha supervisor` always did; it is not a startup refusal.
            eprintln!("Error: {error}");
            return ExitCode::FAILURE;
        }
        match run(cli.supervisor).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Error: {error:#}");
                ExitCode::FAILURE
            }
        }
    }
}

/// Runs one Supervisor until a stop signal arrives.
pub async fn run(command: Supervisor) -> anyhow::Result<()> {
    // Register the stop signals before a listener binds, as `neha serve` does:
    // a termination request that arrives during startup must still be queued.
    let mut stop = Stop::install()
        .map_err(|error| anyhow::anyhow!("cannot listen for a stop signal: {error}"))?;
    let config = match config(command) {
        Ok(config) => config,
        Err(error) => fatal("configuration", error),
    };
    let mode = config.mode;
    let running = match crate::start(config).await {
        Ok(running) => running,
        Err(error) => fatal("startup", error),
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
        .map_err(|error| anyhow::anyhow!("cannot listen for a stop signal: {error}"))?;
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

/// The settings a parsed command line names.
pub fn config(command: Supervisor) -> Result<Config, String> {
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
///
/// The human line below is product output and may name settings; the
/// structured line is the diagnostic a container log pipeline reads, and it
/// carries only the bounded classification, never the refusal text.
fn fatal(error_kind: &'static str, error: impl std::fmt::Display) -> ! {
    tracing::error!(
        target: "neha::supervisor",
        event = "supervisor.start.failed",
        error_kind = error_kind,
        "the Supervisor could not start"
    );
    eprintln!("supervisor: {error}");
    std::process::exit(2);
}

/// The stop signals the Supervisor listens for.
struct Stop {
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
}

impl Stop {
    /// Registers Ctrl-C and, on Unix, SIGTERM before a listener binds.
    fn install() -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self {
                interrupt: signal(SignalKind::interrupt())?,
                terminate: signal(SignalKind::terminate())?,
            })
        }

        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }

    /// Waits for the first stop request.
    async fn wait(&mut self) -> std::io::Result<&'static str> {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.interrupt.recv() => Ok("ctrl_c"),
                _ = self.terminate.recv() => Ok("sigterm"),
            }
        }

        #[cfg(not(unix))]
        {
            tokio::signal::ctrl_c().await?;
            Ok("ctrl_c")
        }
    }
}

/// The two log formats `eng/diagnostics.md` allows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Format {
    Json,
    Text,
}

/// Installs the Supervisor's diagnostics.
///
/// [`Cli::main`] parses the command line first, so `--help`, `--version`, and
/// a clap parse error never read a logging setting; every path that actually
/// runs the Supervisor installs this once before it starts.
///
/// A standalone Supervisor process owns its subscriber: the container starts
/// `neha-supervisor-docker` directly, so this is the one place that reads
/// `NEHA_LOG`, `NEHA_LOG_FORMAT`, and `NEHA_ENV` and writes the JSON line shape
/// with the `neha-supervisor` service identity.
pub fn init_diagnostics() -> Result<(), String> {
    let filters = match std::env::var("NEHA_LOG") {
        Ok(value) => {
            let value = value.trim().to_owned();
            if value.is_empty() {
                return Err("NEHA_LOG is empty; name a level or directives".to_owned());
            }
            value
        }
        Err(std::env::VarError::NotPresent) => "info".to_owned(),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err("NEHA_LOG is not valid UTF-8".to_owned());
        }
    };
    let format = match std::env::var("NEHA_LOG_FORMAT") {
        Ok(value) if value == "json" => Format::Json,
        Ok(value) if value == "text" => Format::Text,
        Ok(value) => {
            return Err(format!(
                "NEHA_LOG_FORMAT must be `json` or `text`, not `{value}`"
            ));
        }
        Err(std::env::VarError::NotPresent) => Format::Json,
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err("NEHA_LOG_FORMAT is not valid UTF-8".to_owned());
        }
    };
    let environment = environment()?;
    let filter = directive_filter(&filters)?;
    let service = "neha-supervisor";
    let version = env!("CARGO_PKG_VERSION");

    match format {
        Format::Json => {
            let mut json_layer = json_subscriber::fmt::layer()
                .with_current_span(false)
                .with_span_list(false)
                .flatten_event(true)
                .with_writer(std::io::stderr);
            {
                let inner = json_layer.inner_layer_mut();
                inner.add_static_field("service", serde_json::json!(service));
                inner.add_static_field("service_version", serde_json::json!(version));
                inner.add_static_field("deployment_environment", serde_json::json!(environment));
            }
            tracing_subscriber::registry()
                .with(json_layer.with_filter(filter_fn(diagnostic_target).and(filter)))
                .try_init()
                .map_err(|error| format!("cannot install the log subscriber: {error}"))?;
        }
        Format::Text => {
            let fmt_layer = tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_ansi(false)
                .with_target(true);
            tracing_subscriber::registry()
                .with(fmt_layer.with_filter(filter_fn(diagnostic_target).and(filter)))
                .try_init()
                .map_err(|error| format!("cannot install the log subscriber: {error}"))?;
        }
    }

    install_panic_hook();
    tracing::debug!(
        target: "neha::diag",
        event = "diag.start",
        log_format = ?format,
        "diagnostics initialized"
    );

    Ok(())
}

/// Targets a Neha diagnostic may use. A dependency target is never enabled,
/// because a dependency logs its own request and message payloads.
const TARGET_PREFIX: &str = "neha::";

fn diagnostic_target(meta: &tracing::Metadata<'_>) -> bool {
    meta.target().starts_with(TARGET_PREFIX)
}

fn environment() -> Result<String, String> {
    const ALLOWED: [&str; 4] = ["development", "staging", "production", "test"];

    match std::env::var("NEHA_ENV") {
        Ok(value) if ALLOWED.contains(&value.as_str()) => Ok(value),
        Ok(value) => Err(format!(
            "NEHA_ENV must be one of development, staging, production, test, not `{value}`"
        )),
        Err(std::env::VarError::NotPresent) => Ok("production".to_owned()),
        Err(std::env::VarError::NotUnicode(_)) => Err("NEHA_ENV is not valid UTF-8".to_owned()),
    }
}

/// Builds the level filter from `RUST_LOG`-style directives.
fn directive_filter(directives: &str) -> Result<Box<dyn Filter<Registry> + Send + Sync>, String> {
    if directives
        .split(',')
        .any(|directive| directive.trim().is_empty())
    {
        return Err("NEHA_LOG has an empty directive".to_owned());
    }

    if plain_directives(directives) {
        let targets = directives
            .parse::<Targets>()
            .map_err(|error| format!("invalid NEHA_LOG directive `{directives}`: {error}"))?;
        return Ok(Box::new(targets));
    }

    let env_filter = EnvFilter::try_new(directives)
        .map_err(|error| format!("invalid NEHA_LOG directive `{directives}`: {error}"))?;
    Ok(Box::new(env_filter))
}

fn plain_directives(directives: &str) -> bool {
    directives.split(',').all(|directive| {
        let directive = directive.trim();
        !directive.is_empty()
            && !directive.starts_with('=')
            && !directive.ends_with('=')
            && directive.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | ':' | '-' | '=')
            })
    })
}

thread_local! {
    static IN_PANIC_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        if IN_PANIC_HOOK.with(|flag| flag.replace(true)) {
            return;
        }

        let location = info.location().map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        });
        let thread = std::thread::current()
            .name()
            .map(str::to_owned)
            .unwrap_or_else(|| "unnamed".to_owned());
        let frames = backtrace_frames();
        if let Some(frames) = &frames {
            tracing::error!(
                target: "neha::diag",
                event = "diag.panic",
                location = location.as_deref(),
                thread = thread.as_str(),
                frames = ?frames,
                "the process panicked"
            );
        } else {
            tracing::error!(
                target: "neha::diag",
                event = "diag.panic",
                location = location.as_deref(),
                thread = thread.as_str(),
                "the process panicked"
            );
        }

        // The default hook prints the payload verbatim. A panic message can
        // carry content, so neither output copies it.
        eprintln!(
            "thread '{thread}' panicked at {} (the panic message is not recorded by diagnostics)",
            location.as_deref().unwrap_or("an unknown location")
        );
        if let Some(frames) = frames {
            for (index, frame) in frames.iter().enumerate() {
                eprintln!("  {index}: {frame}");
            }
        }

        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }));
}

fn backtrace_enabled() -> bool {
    match std::env::var("NEHA_LOG_BACKTRACE").ok().as_deref() {
        Some(value) => value == "1",
        None => std::env::var_os("RUST_BACKTRACE").is_some_and(|value| value != "0"),
    }
}

/// Captures at most five symbol/file/line frames, without addresses or paths.
fn backtrace_frames() -> Option<Vec<String>> {
    backtrace_enabled().then(captured_frames)
}

fn captured_frames() -> Vec<String> {
    let backtrace = std::backtrace::Backtrace::force_capture();
    let mut frames = Vec::new();
    let mut symbol: Option<String> = None;
    for line in backtrace.to_string().lines() {
        let line = line.trim();
        if let Some((index, name)) = line.split_once(": ")
            && !index.is_empty()
            && index.bytes().all(|byte| byte.is_ascii_digit())
        {
            if name.contains("0x") {
                symbol = None;
                continue;
            }
            if let Some(previous) = symbol.replace(name.to_owned()) {
                frames.push(sanitize_frame(&previous));
                if frames.len() == 5 {
                    return frames;
                }
            }
        } else if let Some(location) = line.strip_prefix("at ")
            && let Some(symbol) = &mut symbol
        {
            let parts: Vec<&str> = location.rsplitn(3, ':').collect();
            let (file, line) = match parts.as_slice() {
                [_, line, file] => (*file, Some(*line)),
                [line, file] => (*file, Some(*line)),
                _ => (location, None),
            };
            if let Some(file) = std::path::Path::new(file).file_name() {
                symbol.push_str(" at ");
                symbol.push_str(&sanitize_frame(&file.to_string_lossy()));
                if let Some(line) = line {
                    symbol.push(':');
                    symbol.push_str(line);
                }
            }
        }
    }
    if let Some(symbol) = symbol
        && frames.len() < 5
    {
        frames.push(sanitize_frame(&symbol));
    }
    frames
}

fn sanitize_frame(value: &str) -> String {
    let mut value: String = value
        .chars()
        .filter(|character| !character.is_control())
        .take(512)
        .collect();
    if value.is_empty() {
        value.push_str("<unknown>");
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{directive_filter, plain_directives, sanitize_frame};

    #[test]
    fn plain_directives_use_the_stateless_filter() {
        assert!(plain_directives("info"));
        assert!(plain_directives("info,neha_space=debug,hyper=off"));
        assert!(!plain_directives("[span]=debug"));
        assert!(!plain_directives("info,,debug"));
        assert!(!plain_directives("=debug"));
    }

    #[test]
    fn a_directive_list_is_accepted_or_refused_as_a_whole() {
        assert!(directive_filter("info").is_ok());
        assert!(directive_filter("info,neha_space=debug").is_ok());
        assert!(directive_filter("[span]=debug").is_ok());
        assert!(directive_filter("info,").is_err());
        assert!(directive_filter("=debug").is_err());
        assert!(directive_filter("[span=debug").is_err());
    }

    #[test]
    fn a_frame_drops_control_characters_and_bounds_its_text() {
        assert_eq!(sanitize_frame("neha::work\nsecret"), "neha::worksecret");
        assert_eq!(sanitize_frame("").len(), "<unknown>".len());
        assert_eq!(sanitize_frame(&"x".repeat(600)).len(), 512);
    }
}
