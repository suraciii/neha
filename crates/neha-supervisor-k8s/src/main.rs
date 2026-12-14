//! The `neha-supervisor-k8s` executable.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use neha_supervisor_k8s::http::TaskRegistry;
use neha_supervisor_k8s::supervisor::REQUEST_BUDGET;
use neha_supervisor_k8s::{AppState, Config, Supervisor, router};

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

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
    let client = match kube::Client::try_from(kube_config) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("neha-supervisor-k8s: Kubernetes client failed: {error}");
            return ExitCode::from(2);
        }
    };
    let supervisor = Arc::new(Supervisor::new(client, config));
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
    let shutdown_supervisor = Arc::clone(&supervisor);
    let result = axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal(shutdown_supervisor))
        .await;
    let abandoned = registry.drain(Duration::from_secs(15)).await;
    if abandoned > 0 {
        tracing::error!(
            operations = abandoned,
            "Supervisor operations abandoned after the shutdown deadline"
        );
    }
    if let Some(tasks) = leader_tasks {
        tasks.shutdown(supervisor.leader()).await;
    }
    if let Some(reconciliation) = reconciliation {
        reconciliation.abort();
    }
    supervisor.stop_cache();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("neha-supervisor-k8s: HTTP server failed: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn shutdown_signal(supervisor: Arc<Supervisor>) {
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
    supervisor.begin_draining();
    tracing::info!(
        target: "neha::supervisor",
        event = "supervisor.draining",
        "the Supervisor is draining before shutdown"
    );
}
