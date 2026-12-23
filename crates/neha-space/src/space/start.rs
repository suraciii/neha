//! Binding, opening, and serving one live Space.
//!
//! A Space opens its home, recovers interrupted work, and starts its listener
//! here. The HTTP server module owns the server itself; this module owns the
//! startup sequence that decides when the server begins serving.

use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;

use tokio::net::TcpListener;

use crate::config::{DatabasePlan, DeploymentMode, WorkerPlan};
use crate::home::Home;
use crate::server::{
    ServerError, SpaceOptions, SpaceServer, normalize_public_url, public_url_from_env,
    refuse_unencrypted_listener,
};
use crate::space::Running;
use neha_net::proxy::ProxyConfig;

/// A validated start with its listener already bound.
///
/// Prepare it before opening a home: an invalid public origin, proxy list, or
/// plaintext listener must fail without clearing a home or touching a record.
/// The prepared listener is the one the start uses, so the address that was
/// checked is the address that serves.
pub struct Startup {
    listener: TcpListener,
    addr: SocketAddr,
    public_url: Option<String>,
    proxy: ProxyConfig,
    workers: WorkerPlan,
    kek: Option<Arc<dyn neha_crypto::kek::KekProvider>>,
    containerized: bool,
    database_plan: DatabasePlan,
}

/// Binds a home on loopback and starts serving it.
pub async fn start(home: Home, port: u16) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.public_url = public_url_from_env()?;
    start_with_options(options, port).await
}

/// Binds a home on loopback and starts serving it with a browser client.
pub async fn start_with_ui(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
) -> Result<Running, ServerError> {
    start_with_ui_public(home, port, ui, public_url_from_env()?).await
}

/// Starts a UI-serving Space with an explicit public origin.
///
/// The origin is a full `https://` origin. `--domain` builds one from a host;
/// tests pass an origin directly.
pub async fn start_with_ui_public(
    home: Home,
    port: u16,
    ui: Option<PathBuf>,
    public_url: Option<String>,
) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.ui = ui;
    options.public_url = normalize_public_url(public_url)?;
    start_with_options(options, port).await
}

/// Binds a home on loopback and starts serving it with a tool time limit.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_tool_timeout(
    home: Home,
    port: u16,
    tool_timeout: std::time::Duration,
) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.tool_timeout = tool_timeout;
    options.public_url = public_url_from_env()?;
    start_with_options(options, port).await
}

/// Starts one Space from its already-parsed options, binding its listener first.
async fn start_with_options(mut options: SpaceOptions, port: u16) -> Result<Running, ServerError> {
    options.public_url = normalize_public_url(options.public_url)?;
    let (listener, addr) = bind_startup_listener(port, options.public_url.as_deref()).await?;
    start_bound(options, listener, addr).await
}

/// Starts a Space with an explicit worker configuration, for tests.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_worker_config(
    home: Home,
    port: u16,
    worker_config: Option<crate::workers::WorkerConfig>,
) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.public_url = public_url_from_env()?;
    options.workers = WorkerPlan::from_parts(worker_config, false);
    start_with_options(options, port).await
}

/// Starts one Space from explicit options in an integration test.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_options_for_test(
    options: SpaceOptions,
    port: u16,
) -> Result<Running, ServerError> {
    start_with_options(options, port).await
}

/// Starts a test Space with an explicit clock for unattended expiry.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_clock(
    home: Home,
    port: u16,
    clock: Arc<dyn neha_record::clock::Clock>,
) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.public_url = None;
    options.workers = WorkerPlan::LocalOnly;
    options.clock = clock;
    options.presence_clock = Box::new(crate::presence::SystemClock);
    start_with_options(options, port).await
}

/// Starts a Local test Space with one external HTTPS origin.
#[cfg(any(test, feature = "test-support"))]
pub async fn start_with_external_origin(
    home: Home,
    port: u16,
    external_origin: &str,
) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.public_url = None;
    options.external_origin = normalize_public_url(Some(external_origin.to_owned()))?;
    options.workers = WorkerPlan::LocalOnly;
    start_with_options(options, port).await
}

/// Starts a test Space with independently advanceable expiry and presence clocks.
#[cfg(feature = "test-support")]
pub async fn start_with_presence_clock(
    home: Home,
    port: u16,
    expiry_clock: Arc<dyn neha_record::clock::Clock>,
    presence_clock: Box<dyn crate::presence::Clock>,
) -> Result<Running, ServerError> {
    let mut options = SpaceOptions::from_env(home)?;
    options.public_url = None;
    options.workers = WorkerPlan::LocalOnly;
    options.clock = expiry_clock;
    options.presence_clock = presence_clock;
    start_with_options(options, port).await
}

/// Validates the startup configuration and binds its listener.
///
/// Resolve the configuration in one place before the caller opens its home.
/// A hostname is resolved once here and every address is checked; the bound
/// address is checked again so a wildcard listener cannot pass by name. This
/// is the production entry, so it also reads the deployment's worker
/// configuration.
pub async fn prepare_start(port: u16, public_url: Option<String>) -> Result<Startup, ServerError> {
    let workers = WorkerPlan::from_parts(
        crate::workers::WorkerConfig::from_env()
            .map_err(|error| ServerError::Config(crate::config::ConfigError::Invalid(error)))?,
        crate::workers::workers_disabled_from_env(),
    );
    prepare_start_with(port, public_url, workers).await
}

async fn prepare_start_with(
    port: u16,
    public_url: Option<String>,
    workers: WorkerPlan,
) -> Result<Startup, ServerError> {
    let public_url = normalize_public_url(public_url)?;
    let deployment = DeploymentMode::from_env()?;
    let proxy = ProxyConfig::from_env(deployment).map_err(ServerError::TrustedProxies)?;
    let kek = if deployment == DeploymentMode::Local {
        None
    } else {
        neha_crypto::kek::from_env().map_err(crate::secrets::SecretsError::from)?
    };
    let containerized = crate::config::containerized_space();
    let database_plan = DatabasePlan::from_env(deployment)?;
    let (listener, addr) = bind_startup_listener(port, public_url.as_deref()).await?;

    Ok(Startup {
        listener,
        addr,
        public_url,
        proxy,
        workers,
        kek,
        containerized,
        database_plan,
    })
}

/// Resolves `NEHA_BIND`, validates TLS-proxy rules, and binds the TCP listener.
async fn bind_startup_listener(
    port: u16,
    public_url: Option<&str>,
) -> Result<(TcpListener, SocketAddr), ServerError> {
    // A containerized Space listens on its private network so Caddy and its
    // workers can reach it; a Local Space keeps the loopback default. A
    // listener beyond this machine needs the TLS proxy its public origin names.
    let bind = std::env::var("NEHA_BIND").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let addresses = (bind.as_str(), port)
        .to_socket_addrs()
        .map_err(ServerError::Io)?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err(ServerError::Io(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            format!("{bind}:{port} resolves to no address"),
        )));
    }
    for address in &addresses {
        refuse_unencrypted_listener(*address, public_url)?;
    }
    let mut last_error = None;
    let mut listener = None;
    for address in addresses {
        match TcpListener::bind(address).await {
            Ok(bound) => {
                listener = Some(bound);
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    let listener = listener.ok_or_else(|| {
        ServerError::Io(last_error.unwrap_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no address to bind")
        }))
    })?;
    let addr = listener.local_addr()?;
    refuse_unencrypted_listener(addr, public_url)?;
    Ok((listener, addr))
}

/// Starts a UI-serving Space from a prepared start without re-reading
/// deployment environment variables.
pub async fn start_with_ui_prepared(
    home: Home,
    ui: Option<PathBuf>,
    startup: Startup,
) -> Result<Running, ServerError> {
    let Startup {
        listener,
        addr,
        public_url,
        proxy,
        workers,
        kek,
        containerized,
        database_plan,
    } = startup;
    let options = SpaceOptions {
        home,
        ui,
        tool_timeout: neha_computer::local::DEFAULT_TIMEOUT,
        public_url,
        external_origin: None,
        workers,
        proxy,
        kek,
        containerized,
        database_plan: Some(database_plan),
        clock: Arc::new(neha_record::clock::SystemClock),
        presence_clock: Box::new(crate::presence::SystemClock),
        delegated: None,
    };
    start_bound(options, listener, addr).await
}

/// Starts one Space against an already-bound listener.
async fn start_bound(
    options: SpaceOptions,
    listener: TcpListener,
    addr: SocketAddr,
) -> Result<Running, ServerError> {
    neha_telemetry::diagnostics::install_propagator();
    let _ = crate::metrics::install();
    if let Some(reason) = crate::metrics::token_problem() {
        tracing::warn!(
            target: "neha::metrics",
            event = "metrics.disabled",
            reason,
            "NEHA_METRICS_TOKEN is invalid, so the metrics endpoint stays closed"
        );
    }
    let ui_enabled = options.ui.is_some();
    if let Some(dir) = &options.ui
        && !dir.join("index.html").is_file()
    {
        return Err(ServerError::Ui(dir.clone()));
    }
    let home_root = options.home.root().to_path_buf();
    let server = SpaceServer::open_with(options).await?;
    let server = Arc::new(server);
    let (push_cursor, start_ticket) = server.prepare_for_running(addr).await?;
    let router = server.router();
    let storage = server.storage().clone();
    let running = Running::spawn(
        server,
        listener,
        addr,
        router,
        push_cursor,
        start_ticket,
        storage,
        home_root,
    )
    .await?;

    tracing::info!(
        target: "neha::space",
        event = "space.start",
        version = env!("CARGO_PKG_VERSION"),
        schema_version = neha_record_sql::schema::build_schema_version(),
        protocol_version = neha::surface::PROTOCOL_VERSION,
        addr = %addr,
        public_origin = running.server.public_url.as_deref().unwrap_or(""),
        storage_kind = crate::diagnostics::storage_kind(running.storage()),
        worker_mode = running.server.worker_runtime.is_some(),
        ui = ui_enabled,
        "the Space is serving"
    );

    Ok(running)
}
