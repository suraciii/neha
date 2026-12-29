//! The `neha-supervisor-k8s` executable.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tracing_subscriber::Layer as _;
use tracing_subscriber::Registry;
use tracing_subscriber::filter::{EnvFilter, FilterExt as _, Targets, filter_fn};
use tracing_subscriber::layer::Filter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

use neha_supervisor_k8s::http::{
    ShutdownBudget, SupervisorServer, TaskRegistry, serve_with_shutdown,
};
use neha_supervisor_k8s::supervisor::{
    APISERVER_CONNECT_TIMEOUT_SECS, APISERVER_READ_TIMEOUT_SECS, APISERVER_WRITE_TIMEOUT_SECS,
    REQUEST_BUDGET,
};
use neha_supervisor_k8s::{AppState, Config, Supervisor, router};

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(error) = init_diagnostics() {
        eprintln!("neha-supervisor-k8s: {error}");
        return ExitCode::from(2);
    }

    let config = match Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("neha-supervisor-k8s: {error}");
            return ExitCode::from(2);
        }
    };
    let token = config.token().to_owned();
    let bind = config.bind();
    let max_inflight = config.max_inflight();
    let kube_config = match kube::Config::infer().await {
        Ok(config) => config,
        Err(error) => {
            eprintln!("neha-supervisor-k8s: Kubernetes configuration failed: {error}");
            return ExitCode::from(2);
        }
    };
    let client = match kube::Client::try_from(authoritative_client_config(kube_config.clone())) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("neha-supervisor-k8s: Kubernetes client failed: {error}");
            return ExitCode::from(2);
        }
    };
    let reflector_client = match kube::Client::try_from(reflector_client_config(kube_config)) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("neha-supervisor-k8s: Kubernetes reflector client failed: {error}");
            return ExitCode::from(2);
        }
    };
    let supervisor = Arc::new(Supervisor::with_reflector_client(
        client,
        reflector_client,
        config,
    ));
    let leader_election = supervisor.leader_election_enabled();
    if !leader_election && let Err(error) = supervisor.reconcile_namespace().await {
        eprintln!("neha-supervisor-k8s: startup reconciliation failed: {error}");
        return ExitCode::from(2);
    }
    let registry = Arc::new(TaskRegistry::default());
    let state = Arc::new(AppState::with_limits_and_registry(
        Arc::clone(&supervisor),
        token,
        REQUEST_BUDGET,
        max_inflight,
        Arc::clone(&registry),
    ));
    let listener = match tokio::net::TcpListener::bind(bind).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("neha-supervisor-k8s: cannot listen on {bind}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let cache_started = std::time::Instant::now();
    supervisor.start_cache();
    let sync_supervisor = Arc::clone(&supervisor);
    tokio::spawn(async move {
        sync_supervisor.wait_cache_synced().await;
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.reflector_synced",
            elapsed_ms = cache_started.elapsed().as_millis(),
            "the Pod and Job reflectors completed their initial sync"
        );
    });
    let reconciliation = (!leader_election).then(|| supervisor.clone().spawn_reconciliation());
    let leader_tasks = leader_election.then(|| supervisor.start_leader());
    tracing::info!(%bind, "the Kubernetes Supervisor is listening");
    let result = serve_with_shutdown(
        SupervisorServer {
            listener,
            app: router(state),
            supervisor: Arc::clone(&supervisor),
            registry: Arc::clone(&registry),
            leader_tasks,
            reconciliation,
            budget: ShutdownBudget::default(),
        },
        shutdown_signal(),
    )
    .await;
    match result {
        Ok(report) => {
            tracing::debug!(
                target: "neha::supervisor",
                event = "supervisor.shutdown_complete",
                http_timed_out = report.http_timed_out,
                abandoned_operations = report.abandoned_operations,
                "the Supervisor finished its bounded shutdown"
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("neha-supervisor-k8s: HTTP server failed: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

/// Bounds every authoritative API request and disables automatic retries.
///
/// Connect + write + read is at most the 50 second API server request budget
/// the purge quiescence window is sized against. A mutating attempt therefore
/// cannot stay in flight, or be re-issued by the HTTP client, past that bound.
fn authoritative_client_config(mut config: kube::Config) -> kube::Config {
    config.connect_timeout = Some(Duration::from_secs(APISERVER_CONNECT_TIMEOUT_SECS));
    config.write_timeout = Some(Duration::from_secs(APISERVER_WRITE_TIMEOUT_SECS));
    config.read_timeout = Some(Duration::from_secs(APISERVER_READ_TIMEOUT_SECS));
    config.default_retry = false;
    config
}

/// Bounds reflector connect/write/open while leaving idle watch streams alone.
///
/// A watch can sit idle for its whole server-side timeout, so the HTTP client
/// must not impose a read timeout on it; the reflector bounds its own list and
/// watch-open requests and reconnects with its own capped backoff.
fn reflector_client_config(mut config: kube::Config) -> kube::Config {
    config.connect_timeout = Some(Duration::from_secs(APISERVER_CONNECT_TIMEOUT_SECS));
    config.write_timeout = Some(Duration::from_secs(APISERVER_WRITE_TIMEOUT_SECS));
    config.read_timeout = None;
    config.default_retry = false;
    config
}

#[derive(Clone, Copy, Debug)]
enum LogFormat {
    Json,
    Text,
}

/// Installs the repository's structured diagnostics for the Kubernetes Supervisor.
///
/// `NEHA_LOG` selects the level or directives, `NEHA_LOG_FORMAT` selects JSON
/// (default) or text, and `NEHA_ENV` becomes the line's environment field.
fn init_diagnostics() -> Result<(), String> {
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
        Ok(value) if value == "json" => LogFormat::Json,
        Ok(value) if value == "text" => LogFormat::Text,
        Ok(value) => {
            return Err(format!(
                "NEHA_LOG_FORMAT must be `json` or `text`, not `{value}`"
            ));
        }
        Err(std::env::VarError::NotPresent) => LogFormat::Json,
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err("NEHA_LOG_FORMAT is not valid UTF-8".to_owned());
        }
    };
    let environment =
        neha::diagnostics::parse_environment(std::env::var_os("NEHA_ENV").as_deref())?;
    let filter = directive_filter(&filters)?;
    let service = "neha-supervisor";
    let version = env!("CARGO_PKG_VERSION");

    match format {
        LogFormat::Json => {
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
        LogFormat::Text => {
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

    tracing::debug!(
        target: "neha::diag",
        event = "diag.start",
        log_format = ?format,
        "diagnostics initialized"
    );
    Ok(())
}

/// Enables Neha targets, including this crate's existing module targets.
fn diagnostic_target(meta: &tracing::Metadata<'_>) -> bool {
    let target = meta.target();
    target.starts_with("neha::") || target.starts_with("neha_supervisor_k8s")
}

/// Builds the level filter from `NEHA_LOG`-style directives.
fn directive_filter(directives: &str) -> Result<Box<dyn Filter<Registry> + Send + Sync>, String> {
    if directives
        .split(',')
        .any(|directive| directive.trim().is_empty())
    {
        return Err("NEHA_LOG has an empty directive".to_owned());
    }
    if neha::diagnostics::plain_directives(directives) {
        let targets = directives
            .parse::<Targets>()
            .map_err(|error| format!("invalid NEHA_LOG directive `{directives}`: {error}"))?;
        return Ok(Box::new(targets));
    }
    let env_filter = EnvFilter::try_new(directives)
        .map_err(|error| format!("invalid NEHA_LOG directive `{directives}`: {error}"))?;
    Ok(Box::new(env_filter))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kube_config() -> kube::Config {
        kube::Config::new("https://kubernetes.invalid".parse().expect("a URI"))
    }

    #[test]
    fn the_authoritative_client_sets_bounded_timeouts_and_no_retries() {
        let config = authoritative_client_config(kube_config());
        assert_eq!(
            config.connect_timeout,
            Some(Duration::from_secs(APISERVER_CONNECT_TIMEOUT_SECS))
        );
        assert_eq!(
            config.write_timeout,
            Some(Duration::from_secs(APISERVER_WRITE_TIMEOUT_SECS))
        );
        assert_eq!(
            config.read_timeout,
            Some(Duration::from_secs(APISERVER_READ_TIMEOUT_SECS))
        );
        assert!(!config.default_retry);
    }

    #[test]
    fn the_reflector_client_leaves_watch_reads_unbounded_and_disables_retries() {
        let config = reflector_client_config(kube_config());
        assert_eq!(config.read_timeout, None);
        assert_eq!(
            config.connect_timeout,
            Some(Duration::from_secs(APISERVER_CONNECT_TIMEOUT_SECS))
        );
        assert_eq!(
            config.write_timeout,
            Some(Duration::from_secs(APISERVER_WRITE_TIMEOUT_SECS))
        );
        assert!(!config.default_retry);
    }
}
